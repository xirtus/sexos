// SPDX-License-Identifier: MIT
#include "dispatcher.h"

enum { PAGE_BYTES = 4096 };

int sexos_nvk_pool_open(struct sexos_nvk_dispatcher *d, uint32_t task)
{
    if (d->memory.size > SEXOS_NVK_POOL_PAGES * PAGE_BYTES ||
        !sexos_nvk_memory_publish(d, task))
        return 0;
    d->pool.open = 1;
    return 1;
}

int sexos_nvk_pool_alloc(struct sexos_nvk_dispatcher *d, uint32_t task,
    uint64_t bytes, uint64_t alignment, struct sexos_nvk_slice *out)
{
    struct sexos_nvk_private_binding binding;
    if (!out || !d->pool.open || !bytes || alignment > PAGE_BYTES ||
        (alignment & (alignment - 1)) || d->pool.serial == UINT64_MAX ||
        !sexos_nvk_object_private_binding(d, task, &d->object, &binding) ||
        bytes > binding.size)
        return 0;

    unsigned pages = (unsigned)((bytes + PAGE_BYTES - 1) / PAGE_BYTES);
    for (unsigned first = 0; first + pages <= binding.size / PAGE_BYTES; first++) {
        unsigned mask = ((1u << pages) - 1) << first;
        if (d->pool.used & mask)
            continue;
        if (!sexos_nvk_object_ref(d, task, &d->object))
            return 0;
        d->pool.used |= mask;
        d->pool.count[first] = pages;
        d->pool.generation[first] = ++d->pool.serial;
        *out = (struct sexos_nvk_slice){d, d->pool.serial, first};
        return 1;
    }
    return 0;
}

static int current(const struct sexos_nvk_dispatcher *d, struct sexos_nvk_slice slice)
{
    return slice.device == d && slice.first < SEXOS_NVK_POOL_PAGES &&
           d->pool.count[slice.first] && d->pool.generation[slice.first] == slice.generation;
}

int sexos_nvk_slice_binding(struct sexos_nvk_dispatcher *d, uint32_t task,
    struct sexos_nvk_slice slice, struct sexos_nvk_private_binding *out)
{
    if (!out || !current(d, slice) ||
        !sexos_nvk_object_private_binding(d, task, &d->object, out))
        return 0;
    out->va += slice.first * PAGE_BYTES;
    out->size = d->pool.count[slice.first] * PAGE_BYTES;
    return 1;
}

int sexos_nvk_slice_free(struct sexos_nvk_dispatcher *d, uint32_t task,
    struct sexos_nvk_slice slice)
{
    if (!current(d, slice) || !sexos_nvk_object_unref(d, task, &d->object))
        return 0;
    unsigned mask = ((1u << d->pool.count[slice.first]) - 1) << slice.first;
    d->pool.used &= ~mask;
    d->pool.count[slice.first] = 0;
    return 1;
}

int sexos_nvk_pool_close(struct sexos_nvk_dispatcher *d, uint32_t task)
{
    if (!d->pool.open || !sexos_nvk_object_unref(d, task, &d->object))
        return 0;
    d->pool.open = 0;
    return 1;
}
