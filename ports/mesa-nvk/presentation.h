// SPDX-License-Identifier: MIT
#ifndef SEXOS_NVK_PRESENTATION_H
#define SEXOS_NVK_PRESENTATION_H

#include <stdbool.h>
#include <stdint.h>

/* Service protocol, not a Vulkan handle or an authority grant. Version 1 is
 * deliberately restricted to a CPU-visible linear staging copy. */
#define SEXOS_PRESENT_ABI_VERSION 1u
#define SEXOS_PRESENT_MAX_IMAGES 4u
#define SEXOS_PRESENT_FORMAT_XRGB8888 1u
#define SEXOS_PRESENT_LINEAR_MODIFIER 0u
#define SEXOS_PRESENT_CAP_STAGING_COPY 1u

enum sexos_present_result {
    SEXOS_PRESENT_OK, SEXOS_PRESENT_NOT_READY, SEXOS_PRESENT_OUT_OF_DATE,
    SEXOS_PRESENT_BAD_ARGUMENT, SEXOS_PRESENT_STALE, SEXOS_PRESENT_BAD_STATE,
    SEXOS_PRESENT_DEVICE_LOST
};

struct sexos_present_caps {
    uint32_t version;
    uint32_t size;
    uint64_t service_epoch;
    uint32_t format;
    uint32_t width, height, stride_bytes;
    uint64_t modifier;
    uint32_t image_count;
    uint32_t feature_bits;
};

/* A ticket is scoped to one service epoch and swapchain generation. The
 * serial prevents an old acquire of the same slot authorizing a new present. */
struct sexos_present_ticket {
    uint64_t service_epoch, generation, serial;
    uint32_t image_index;
};

enum sexos_present_phase {
    SEXOS_IMAGE_FREE, SEXOS_IMAGE_ACQUIRED, SEXOS_IMAGE_QUEUED,
    SEXOS_IMAGE_VISIBLE, SEXOS_IMAGE_RELEASE_READY
};

struct sexos_present_image {
    enum sexos_present_phase phase;
    uint64_t serial, release_value, producer_value, frame_sequence;
};

/* One service-owned surface. The service serializes calls and owns backing;
 * neither this model nor a ticket transfers a framebuffer or DMA capability. */
struct sexos_present_chain {
    struct sexos_present_caps caps;
    struct sexos_present_image images[SEXOS_PRESENT_MAX_IMAGES];
    uint64_t generation, next_serial, last_frame_sequence;
    uint64_t last_published_sequence, last_release_value;
    uint32_t visible_index;
    bool has_visible, out_of_date, lost;
};

enum sexos_present_result sexos_present_init(struct sexos_present_chain *chain,
    const struct sexos_present_caps *caps);
enum sexos_present_result sexos_present_acquire(struct sexos_present_chain *chain,
    uint64_t completed_release, struct sexos_present_ticket *ticket,
    uint64_t *acquire_wait_value);
enum sexos_present_result sexos_present_queue(struct sexos_present_chain *chain,
    const struct sexos_present_ticket *ticket, uint64_t producer_done_value,
    uint64_t frame_sequence);
enum sexos_present_result sexos_present_publish(struct sexos_present_chain *chain,
    const struct sexos_present_ticket *ticket, uint64_t completed_producer);
enum sexos_present_result sexos_present_release(struct sexos_present_chain *chain,
    const struct sexos_present_ticket *ticket, uint64_t release_value);
enum sexos_present_result sexos_present_discard(struct sexos_present_chain *chain,
    const struct sexos_present_ticket *ticket, uint64_t completed_producer);
enum sexos_present_result sexos_present_detach(struct sexos_present_chain *chain);
void sexos_present_resize(struct sexos_present_chain *chain);
enum sexos_present_result sexos_present_recreate(struct sexos_present_chain *chain,
    const struct sexos_present_caps *caps, uint64_t completed_release);
/* oldSwapchain path: caller retains old backing and its chain until all old
 * producer work and display releases finish. New acquisitions use new_chain. */
enum sexos_present_result sexos_present_replace(struct sexos_present_chain *old_chain,
    struct sexos_present_chain *new_chain, const struct sexos_present_caps *caps);
enum sexos_present_result sexos_present_retire_old(
    const struct sexos_present_chain *old_chain, uint64_t completed_release);
void sexos_present_device_lost(struct sexos_present_chain *chain);

#endif
