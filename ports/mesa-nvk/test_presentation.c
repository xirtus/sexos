// SPDX-License-Identifier: MIT
#include "presentation.h"
#include <assert.h>
#include <stdio.h>

static struct sexos_present_caps caps(uint32_t width, uint32_t height)
{
    return (struct sexos_present_caps){
        .version = SEXOS_PRESENT_ABI_VERSION,
        .size = sizeof(struct sexos_present_caps),
        .service_epoch = 9, .format = SEXOS_PRESENT_FORMAT_XRGB8888,
        .width = width, .height = height, .stride_bytes = width * 4,
        .modifier = SEXOS_PRESENT_LINEAR_MODIFIER, .image_count = 2,
        .feature_bits = SEXOS_PRESENT_CAP_STAGING_COPY};
}

static void normal_and_resize(void)
{
    struct sexos_present_chain chain;
    struct sexos_present_caps c = caps(1920, 1080);
    struct sexos_present_ticket a, b, fresh;
    uint64_t wait;
    assert(sexos_present_init(&chain, &c) == SEXOS_PRESENT_OK);
    assert(sexos_present_acquire(&chain, 0, &a, &wait) == SEXOS_PRESENT_OK);
    assert(wait == 0 && a.image_index == 0);
    assert(sexos_present_acquire(&chain, 0, &b, &wait) == SEXOS_PRESENT_OK);
    assert(b.image_index == 1);
    assert(sexos_present_acquire(&chain, 0, &fresh, &wait) == SEXOS_PRESENT_NOT_READY);
    assert(sexos_present_queue(&chain, &a, 5, 1) == SEXOS_PRESENT_OK);
    assert(sexos_present_publish(&chain, &a, 4) == SEXOS_PRESENT_NOT_READY);
    assert(sexos_present_publish(&chain, &a, 5) == SEXOS_PRESENT_OK);
    assert(sexos_present_publish(&chain, &a, 5) == SEXOS_PRESENT_BAD_STATE);
    assert(sexos_present_release(&chain, &a, 1) == SEXOS_PRESENT_BAD_STATE);
    assert(sexos_present_queue(&chain, &b, 6, 2) == SEXOS_PRESENT_OK);
    assert(sexos_present_publish(&chain, &b, 6) == SEXOS_PRESENT_OK);
    assert(sexos_present_release(&chain, &a, 1) == SEXOS_PRESENT_OK);
    assert(sexos_present_release(&chain, &a, 2) == SEXOS_PRESENT_BAD_STATE);
    assert(sexos_present_acquire(&chain, 0, &fresh, &wait) == SEXOS_PRESENT_NOT_READY);
    assert(sexos_present_acquire(&chain, 1, &fresh, &wait) == SEXOS_PRESENT_OK);
    assert(wait == 1 && fresh.image_index == 0 && fresh.serial != a.serial);
    assert(sexos_present_queue(&chain, &a, 7, 3) == SEXOS_PRESENT_STALE);
    sexos_present_resize(&chain);
    assert(sexos_present_acquire(&chain, 1, &a, &wait) == SEXOS_PRESENT_OUT_OF_DATE);
    c = caps(1280, 720);
    assert(sexos_present_recreate(&chain, &c, 1) == SEXOS_PRESENT_BAD_STATE);
    assert(sexos_present_discard(&chain, &fresh, 0) == SEXOS_PRESENT_OK);
    assert(sexos_present_detach(&chain) == SEXOS_PRESENT_OK);
    assert(sexos_present_release(&chain, &b, 2) == SEXOS_PRESENT_OK);
    assert(sexos_present_recreate(&chain, &c, 1) == SEXOS_PRESENT_NOT_READY);
    assert(sexos_present_recreate(&chain, &c, 2) == SEXOS_PRESENT_OK);
    assert(sexos_present_queue(&chain, &b, 8, 3) == SEXOS_PRESENT_STALE);
    assert(sexos_present_acquire(&chain, 2, &fresh, &wait) == SEXOS_PRESENT_OK);
    assert(fresh.generation == 2 && wait == 0);
    fresh.service_epoch++;
    assert(sexos_present_queue(&chain, &fresh, 8, 3) == SEXOS_PRESENT_STALE);
}

static void reordered_and_lost(void)
{
    struct sexos_present_chain chain;
    struct sexos_present_caps c = caps(640, 480);
    struct sexos_present_ticket a, b;
    uint64_t wait;
    assert(sexos_present_init(&chain, &c) == SEXOS_PRESENT_OK);
    assert(sexos_present_acquire(&chain, 0, &a, &wait) == SEXOS_PRESENT_OK);
    assert(sexos_present_acquire(&chain, 0, &b, &wait) == SEXOS_PRESENT_OK);
    assert(sexos_present_queue(&chain, &a, 10, 1) == SEXOS_PRESENT_OK);
    assert(sexos_present_queue(&chain, &b, 11, 2) == SEXOS_PRESENT_OK);
    assert(sexos_present_publish(&chain, &b, 11) == SEXOS_PRESENT_OK);
    assert(sexos_present_publish(&chain, &a, 10) == SEXOS_PRESENT_BAD_STATE);
    assert(sexos_present_discard(&chain, &a, 9) == SEXOS_PRESENT_NOT_READY);
    assert(sexos_present_discard(&chain, &a, 10) == SEXOS_PRESENT_OK);
    sexos_present_device_lost(&chain);
    assert(sexos_present_detach(&chain) == SEXOS_PRESENT_DEVICE_LOST);
    assert(sexos_present_acquire(&chain, 100, &a, &wait) == SEXOS_PRESENT_DEVICE_LOST);
    assert(sexos_present_publish(&chain, &b, 100) == SEXOS_PRESENT_DEVICE_LOST);
}

static void invalid_caps(void)
{
    struct sexos_present_chain chain;
    struct sexos_present_caps c = caps(1920, 1080);
    c.version++;
    assert(sexos_present_init(&chain, &c) == SEXOS_PRESENT_BAD_ARGUMENT);
    c = caps(1920, 1080);
    c.stride_bytes = 4;
    assert(sexos_present_init(&chain, &c) == SEXOS_PRESENT_BAD_ARGUMENT);
    c = caps(1920, 1080);
    c.modifier = 1;
    assert(sexos_present_init(&chain, &c) == SEXOS_PRESENT_BAD_ARGUMENT);
    c = caps(1920, 1080);
    c.image_count = 5;
    assert(sexos_present_init(&chain, &c) == SEXOS_PRESENT_BAD_ARGUMENT);
    c = caps(1920, 1080);
    c.feature_bits |= 2;
    assert(sexos_present_init(&chain, &c) == SEXOS_PRESENT_BAD_ARGUMENT);
}

int main(void)
{
    normal_and_resize();
    reordered_and_lost();
    invalid_caps();
    puts("presentation contract: ok");
    return 0;
}
