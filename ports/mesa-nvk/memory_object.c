// SPDX-License-Identifier: MIT
#include "dispatcher.h"

static int owns(const struct sexos_nvk_dispatcher *d, uint32_t task,
                const struct sexos_nvk_memory_object *obj)
{
    return task && task == d->owner && obj == &d->object && obj->refs;
}

static int live(const struct sexos_nvk_dispatcher *d)
{
    return !d->lost && d->epoch == d->object.epoch &&
           d->memory.step == SEXOS_NVK_MEMORY_BOUND &&
           d->memory.handle == d->object.handle;
}

struct sexos_nvk_memory_object *sexos_nvk_memory_publish(
    struct sexos_nvk_dispatcher *d, uint32_t task)
{
    if (!task || task != d->owner || d->lost || d->epoch != 1 ||
        d->object.epoch || d->memory.step != SEXOS_NVK_MEMORY_BOUND)
        return 0;
    d->object = (struct sexos_nvk_memory_object){
        .epoch = d->epoch, .handle = d->memory.handle, .refs = 1
    };
    return &d->object;
}

int sexos_nvk_object_ref(struct sexos_nvk_dispatcher *d, uint32_t task,
    struct sexos_nvk_memory_object *obj)
{
    if (!owns(d, task, obj) || !live(d) || obj->refs == UINT32_MAX)
        return 0;
    obj->refs++;
    return 1;
}

int sexos_nvk_object_private_binding(struct sexos_nvk_dispatcher *d, uint32_t task,
    struct sexos_nvk_memory_object *obj, struct sexos_nvk_private_binding *out)
{
    if (!out || !owns(d, task, obj) || !live(d))
        return 0;
    *out = (struct sexos_nvk_private_binding){
        .va = d->memory.va, .size = d->memory.size, .bind_alignment = 4096
    };
    return 1;
}

int sexos_nvk_object_unref(struct sexos_nvk_dispatcher *d, uint32_t task,
    struct sexos_nvk_memory_object *obj)
{
    if (!owns(d, task, obj))
        return 0;
    if (obj->refs == 1 && !d->lost &&
        (!live(d) || !sexos_nvk_memory_destroy(&d->memory)))
        return 0;
    obj->refs--;
    return 1;
}
