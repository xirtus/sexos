// SPDX-License-Identifier: MIT
#include "presentation.h"
#include <stddef.h>

static bool valid_caps(const struct sexos_present_caps *c)
{
    if (!c || c->version != SEXOS_PRESENT_ABI_VERSION ||
        c->size != sizeof(*c) || !c->service_epoch ||
        c->feature_bits != SEXOS_PRESENT_CAP_STAGING_COPY ||
        c->format != SEXOS_PRESENT_FORMAT_XRGB8888 ||
        c->modifier != SEXOS_PRESENT_LINEAR_MODIFIER ||
        c->image_count < 2 || c->image_count > SEXOS_PRESENT_MAX_IMAGES ||
        !c->width || !c->height || c->width > 8192 || c->height > 4320)
        return false;
    /* This is a staging row, not the GA104 scanout allocation. The display
     * service chooses its own aligned HDMI pitch on the final copy. */
    return (uint64_t)c->stride_bytes >= (uint64_t)c->width * 4 &&
           c->stride_bytes % 4 == 0 &&
           (uint64_t)c->stride_bytes * c->height <= UINT32_MAX;
}

enum sexos_present_result sexos_present_init(struct sexos_present_chain *chain,
    const struct sexos_present_caps *caps)
{
    if (!chain || !valid_caps(caps)) return SEXOS_PRESENT_BAD_ARGUMENT;
    *chain = (struct sexos_present_chain){0};
    chain->caps = *caps;
    chain->generation = 1;
    return SEXOS_PRESENT_OK;
}

static enum sexos_present_result ticket_image(struct sexos_present_chain *chain,
    const struct sexos_present_ticket *ticket, struct sexos_present_image **image)
{
    if (!chain || !ticket || !image) return SEXOS_PRESENT_BAD_ARGUMENT;
    if (chain->lost) return SEXOS_PRESENT_DEVICE_LOST;
    if (ticket->service_epoch != chain->caps.service_epoch ||
        ticket->generation != chain->generation || !ticket->serial ||
        ticket->image_index >= chain->caps.image_count)
        return SEXOS_PRESENT_STALE;
    *image = &chain->images[ticket->image_index];
    if ((*image)->serial != ticket->serial) return SEXOS_PRESENT_STALE;
    return SEXOS_PRESENT_OK;
}

enum sexos_present_result sexos_present_acquire(struct sexos_present_chain *chain,
    uint64_t completed_release, struct sexos_present_ticket *ticket,
    uint64_t *acquire_wait_value)
{
    if (!chain || !ticket || !acquire_wait_value) return SEXOS_PRESENT_BAD_ARGUMENT;
    if (chain->lost) return SEXOS_PRESENT_DEVICE_LOST;
    if (chain->out_of_date) return SEXOS_PRESENT_OUT_OF_DATE;
    if (chain->next_serial == UINT64_MAX) return SEXOS_PRESENT_DEVICE_LOST;
    *acquire_wait_value = 0;
    uint64_t next_release = UINT64_MAX;
    for (uint32_t i = 0; i < chain->caps.image_count; i++) {
        struct sexos_present_image *image = &chain->images[i];
        if (image->release_value > completed_release &&
            image->release_value < next_release)
            next_release = image->release_value;
        if (image->phase != SEXOS_IMAGE_FREE || image->release_value > completed_release)
            continue;
        image->phase = SEXOS_IMAGE_ACQUIRED;
        image->serial = ++chain->next_serial;
        *ticket = (struct sexos_present_ticket){
            chain->caps.service_epoch, chain->generation, image->serial, i};
        *acquire_wait_value = image->release_value;
        return SEXOS_PRESENT_OK;
    }
    /* Zero means wait for a Display release event: an acquired or visible
     * image has not yet received a release timeline value. */
    if (next_release != UINT64_MAX) *acquire_wait_value = next_release;
    return SEXOS_PRESENT_NOT_READY;
}

enum sexos_present_result sexos_present_queue(struct sexos_present_chain *chain,
    const struct sexos_present_ticket *ticket, uint64_t producer_done_value,
    uint64_t frame_sequence)
{
    struct sexos_present_image *image;
    enum sexos_present_result result = ticket_image(chain, ticket, &image);
    if (result != SEXOS_PRESENT_OK) return result;
    if (chain->out_of_date) return SEXOS_PRESENT_OUT_OF_DATE;
    if (image->phase != SEXOS_IMAGE_ACQUIRED) return SEXOS_PRESENT_BAD_STATE;
    if (!producer_done_value || !frame_sequence ||
        frame_sequence <= chain->last_frame_sequence) return SEXOS_PRESENT_BAD_ARGUMENT;
    image->producer_value = producer_done_value;
    image->frame_sequence = frame_sequence;
    image->phase = SEXOS_IMAGE_QUEUED;
    chain->last_frame_sequence = frame_sequence;
    return SEXOS_PRESENT_OK;
}

enum sexos_present_result sexos_present_publish(struct sexos_present_chain *chain,
    const struct sexos_present_ticket *ticket, uint64_t completed_producer)
{
    struct sexos_present_image *image;
    enum sexos_present_result result = ticket_image(chain, ticket, &image);
    if (result != SEXOS_PRESENT_OK) return result;
    if (chain->out_of_date) return SEXOS_PRESENT_OUT_OF_DATE;
    if (image->phase != SEXOS_IMAGE_QUEUED) return SEXOS_PRESENT_BAD_STATE;
    if (image->producer_value > completed_producer) return SEXOS_PRESENT_NOT_READY;
    if (image->frame_sequence <= chain->last_published_sequence)
        return SEXOS_PRESENT_BAD_STATE;
    if (chain->has_visible)
        chain->images[chain->visible_index].phase = SEXOS_IMAGE_RELEASE_READY;
    image->phase = SEXOS_IMAGE_VISIBLE;
    chain->visible_index = ticket->image_index;
    chain->has_visible = true;
    chain->last_published_sequence = image->frame_sequence;
    return SEXOS_PRESENT_OK;
}

enum sexos_present_result sexos_present_release(struct sexos_present_chain *chain,
    const struct sexos_present_ticket *ticket, uint64_t release_value)
{
    struct sexos_present_image *image;
    enum sexos_present_result result = ticket_image(chain, ticket, &image);
    if (result != SEXOS_PRESENT_OK) return result;
    if (image->phase != SEXOS_IMAGE_RELEASE_READY) return SEXOS_PRESENT_BAD_STATE;
    if (!release_value || release_value <= chain->last_release_value)
        return SEXOS_PRESENT_BAD_ARGUMENT;
    image->release_value = release_value;
    image->phase = SEXOS_IMAGE_FREE;
    chain->last_release_value = release_value;
    return SEXOS_PRESENT_OK;
}

enum sexos_present_result sexos_present_discard(struct sexos_present_chain *chain,
    const struct sexos_present_ticket *ticket, uint64_t completed_producer)
{
    struct sexos_present_image *image;
    enum sexos_present_result result = ticket_image(chain, ticket, &image);
    if (result != SEXOS_PRESENT_OK) return result;
    if (image->phase != SEXOS_IMAGE_ACQUIRED && image->phase != SEXOS_IMAGE_QUEUED)
        return SEXOS_PRESENT_BAD_STATE;
    if (image->phase == SEXOS_IMAGE_QUEUED &&
        image->producer_value > completed_producer) return SEXOS_PRESENT_NOT_READY;
    image->phase = SEXOS_IMAGE_FREE;
    return SEXOS_PRESENT_OK;
}

enum sexos_present_result sexos_present_detach(struct sexos_present_chain *chain)
{
    if (!chain) return SEXOS_PRESENT_BAD_ARGUMENT;
    if (chain->lost) return SEXOS_PRESENT_DEVICE_LOST;
    if (chain->has_visible) {
        chain->images[chain->visible_index].phase = SEXOS_IMAGE_RELEASE_READY;
        chain->has_visible = false;
    }
    return SEXOS_PRESENT_OK;
}

void sexos_present_resize(struct sexos_present_chain *chain)
{
    if (chain) chain->out_of_date = true;
}

enum sexos_present_result sexos_present_recreate(struct sexos_present_chain *chain,
    const struct sexos_present_caps *caps, uint64_t completed_release)
{
    if (!chain || !valid_caps(caps)) return SEXOS_PRESENT_BAD_ARGUMENT;
    if (chain->lost) return SEXOS_PRESENT_DEVICE_LOST;
    if (!chain->out_of_date || chain->has_visible ||
        caps->service_epoch != chain->caps.service_epoch)
        return SEXOS_PRESENT_BAD_STATE;
    for (uint32_t i = 0; i < chain->caps.image_count; i++)
        if (chain->images[i].phase != SEXOS_IMAGE_FREE ||
            chain->images[i].release_value > completed_release)
            return SEXOS_PRESENT_NOT_READY;
    if (chain->generation == UINT64_MAX) return SEXOS_PRESENT_DEVICE_LOST;
    chain->caps = *caps;
    for (uint32_t i = 0; i < SEXOS_PRESENT_MAX_IMAGES; i++)
        chain->images[i] = (struct sexos_present_image){0};
    chain->generation++;
    chain->has_visible = false;
    chain->out_of_date = false;
    return SEXOS_PRESENT_OK;
}

void sexos_present_device_lost(struct sexos_present_chain *chain)
{
    if (chain) chain->lost = true;
}

enum sexos_present_result sexos_present_replace(struct sexos_present_chain *old_chain,
    struct sexos_present_chain *new_chain, const struct sexos_present_caps *caps)
{
    if (!old_chain || !new_chain || old_chain == new_chain || !valid_caps(caps))
        return SEXOS_PRESENT_BAD_ARGUMENT;
    if (old_chain->lost) return SEXOS_PRESENT_DEVICE_LOST;
    if (caps->service_epoch != old_chain->caps.service_epoch ||
        old_chain->generation == UINT64_MAX)
        return SEXOS_PRESENT_BAD_STATE;
    enum sexos_present_result result = sexos_present_init(new_chain, caps);
    if (result != SEXOS_PRESENT_OK) return result;
    new_chain->generation = old_chain->generation + 1;
    old_chain->out_of_date = true;
    return SEXOS_PRESENT_OK;
}

enum sexos_present_result sexos_present_retire_old(
    const struct sexos_present_chain *old_chain, uint64_t completed_release)
{
    if (!old_chain) return SEXOS_PRESENT_BAD_ARGUMENT;
    if (old_chain->lost) return SEXOS_PRESENT_DEVICE_LOST;
    if (!old_chain->out_of_date || old_chain->has_visible)
        return SEXOS_PRESENT_BAD_STATE;
    for (uint32_t i = 0; i < old_chain->caps.image_count; i++)
        if (old_chain->images[i].phase != SEXOS_IMAGE_FREE ||
            old_chain->images[i].release_value > completed_release)
            return SEXOS_PRESENT_NOT_READY;
    return SEXOS_PRESENT_OK;
}
