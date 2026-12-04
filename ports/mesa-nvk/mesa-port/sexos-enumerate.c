// SPDX-License-Identifier: MIT
#include "sexos-enumerate.h"

static _Thread_local const struct nvk_sexos_inbox *current;

void nvk_sexos_set_inbox(const struct nvk_sexos_inbox *inbox)
{
    current = inbox;
}

enum nvk_sexos_probe nvk_sexos_probe_inbox(void)
{
    const struct nvk_sexos_inbox *inbox = current;
    if (!inbox || !inbox->dispatcher || !inbox->pump)
        return NVK_SEXOS_ERROR;
    struct sexos_nvk_dispatcher *d = inbox->dispatcher;
    if (!inbox->task || inbox->task != d->owner || d->lost)
        return NVK_SEXOS_ERROR;

    for (unsigned i = 0; i < 4096; i++) {
        if (d->pending == SEXOS_NVK_ROUTE_IDLE) {
            if (sexos_nvk_dispatcher_send(d, inbox->task, SEXOS_NVK_ROUTE_QUERY) != SEXOS_NVK_SENT)
                return NVK_SEXOS_ERROR;
        } else if (d->pending != SEXOS_NVK_ROUTE_QUERY) {
            return NVK_SEXOS_ERROR;
        }
        if (!inbox->pump(inbox->context) || d->lost)
            return NVK_SEXOS_ERROR;
        if (d->pending != SEXOS_NVK_ROUTE_IDLE)
            continue;
        if (d->query_status == SEXOS_NVK_QUERY_COMPLETE) {
            struct sexos_nvk_discovery snapshot;
            if (!sexos_nvk_query_snapshot(&d->query, &snapshot))
                return NVK_SEXOS_ERROR;
            return sexos_nvk_discovery_ready(&snapshot) ? NVK_SEXOS_ELIGIBLE : NVK_SEXOS_EMPTY;
        }
        if (d->query_status != SEXOS_NVK_QUERY_SEND)
            return NVK_SEXOS_ERROR;
    }
    return NVK_SEXOS_ERROR;
}
