// SPDX-License-Identifier: MIT
#include "listen.h"

enum sexos_nvk_pump_result sexos_nvk_runtime_poll(
    struct sexos_nvk_dispatcher *d, uint32_t task, struct sexos_nvk_message *out)
{
    if (!out || !task || task != d->owner)
        return SEXOS_NVK_PUMP_DENIED;
    if (!sexos_nvk_listen_default(out))
        return SEXOS_NVK_PUMP_EMPTY;
    if (!sexos_nvk_dispatcher_receive(d, task, out->type, out->sender_pd, out->arg0))
        return SEXOS_NVK_PUMP_FORWARD;
    return SEXOS_NVK_PUMP_HANDLED;
}

enum sexos_nvk_send_result sexos_nvk_zero_page_begin(
    struct sexos_nvk_dispatcher *d, uint32_t task)
{
    if (!task || task != d->owner || d->lost || d->epoch != 1)
        return SEXOS_NVK_DENIED;
    if (d->pending != SEXOS_NVK_ROUTE_IDLE)
        return SEXOS_NVK_OCCUPIED;
    /* PD53 zeroes the coherent DMA tail before acknowledging ALLOC_SYSMEM. */
    if (!sexos_nvk_memory_begin(&d->memory, d->slot,
                                SEXOS_NVK_COHERENT_SYSTEM, 4096, 4096))
        return SEXOS_NVK_DENIED;
    return sexos_nvk_dispatcher_send(d, task, SEXOS_NVK_ROUTE_MEMORY);
}
