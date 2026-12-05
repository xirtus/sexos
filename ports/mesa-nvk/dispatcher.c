// SPDX-License-Identifier: MIT
#include "dispatcher.h"

static void lose(struct sexos_nvk_dispatcher *d)
{
    d->lost = 1;
    d->context = 0;
    d->fixture = SEXOS_NVK_FIXTURE_LOST;
    d->query = (struct sexos_nvk_query){0};
    d->query_status = SEXOS_NVK_QUERY_EPOCH_CHANGED;
    if (d->memory.step != SEXOS_NVK_MEMORY_EMPTY &&
        d->memory.step != SEXOS_NVK_MEMORY_RETIRED &&
        d->memory.step != SEXOS_NVK_MEMORY_FAILED) {
        if (d->memory.failure == SEXOS_NVK_RESOURCE_OK)
            d->memory.failure = SEXOS_NVK_RESOURCE_LOST;
        d->memory.step = SEXOS_NVK_MEMORY_QUARANTINED;
        d->memory.awaiting = 0;
    }
}

int sexos_nvk_dispatcher_init(struct sexos_nvk_dispatcher *d, uint32_t owner,
    uint64_t slot)
{
    if (!owner || d->owner)
        return 0;
    d->owner = owner;
    d->slot = slot;
    return 1;
}

void sexos_nvk_dispatcher_observe_epoch(struct sexos_nvk_dispatcher *d,
    uint32_t task, uint64_t epoch)
{
    if (!task || task != d->owner || d->lost)
        return;
    uint64_t partial = d->query.values[SEXOS_NVK_CAP_SERVICE_EPOCH];
    if (!epoch || (d->epoch && epoch != d->epoch) ||
        (partial && epoch != partial) || (d->observed_epoch && epoch != d->observed_epoch))
        lose(d);
    else
        d->observed_epoch = epoch;
}

enum sexos_nvk_send_result sexos_nvk_dispatcher_send(
    struct sexos_nvk_dispatcher *d, uint32_t task, enum sexos_nvk_route route)
{
    if (!task || task != d->owner || d->lost)
        return SEXOS_NVK_DENIED;
    if (d->pending != SEXOS_NVK_ROUTE_IDLE)
        return SEXOS_NVK_OCCUPIED;
    if (route != SEXOS_NVK_ROUTE_QUERY && !d->epoch)
        return SEXOS_NVK_DENIED;

    switch (route) {
    case SEXOS_NVK_ROUTE_QUERY:
        if (d->query_status != SEXOS_NVK_QUERY_SEND)
            d->query = (struct sexos_nvk_query){0};
        d->query_status = sexos_nvk_query_enqueue(&d->query, d->slot, &d->enqueue_status);
        break;
    case SEXOS_NVK_ROUTE_MEMORY:
        if (d->epoch != 1 || d->memory.slot != d->slot ||
            !sexos_nvk_memory_enqueue(&d->memory, &d->enqueue_status))
            return SEXOS_NVK_DENIED;
        break;
    case SEXOS_NVK_ROUTE_CREATE:
        if (d->context)
            return SEXOS_NVK_DENIED;
        d->enqueue_status = sexos_nvk_create_fixture_context(d->slot);
        break;
    case SEXOS_NVK_ROUTE_DISPATCH:
        if (!d->context || d->fixture != SEXOS_NVK_FIXTURE_CONTEXT)
            return SEXOS_NVK_DENIED;
        d->enqueue_status = sexos_nvk_dispatch_add_one(d->slot, d->context);
        break;
    case SEXOS_NVK_ROUTE_POLL:
        if (!d->context || (d->fixture != SEXOS_NVK_FIXTURE_PENDING &&
                            d->fixture != SEXOS_NVK_FIXTURE_ACCEPTED))
            return SEXOS_NVK_DENIED;
        d->enqueue_status = sexos_nvk_poll_fixture_point(d->slot, d->context);
        break;
    default:
        return SEXOS_NVK_DENIED;
    }
    if (d->enqueue_status)
        return SEXOS_NVK_RETRY;
    d->pending = route;
    return SEXOS_NVK_SENT;
}

int sexos_nvk_dispatcher_receive(struct sexos_nvk_dispatcher *d, uint32_t task,
    uint64_t type, uint32_t sender, uint64_t word)
{
    if (!task || task != d->owner || type != 1 || sender != 53)
        return 0;

    enum sexos_nvk_route route = d->pending;
    d->pending = SEXOS_NVK_ROUTE_IDLE;
    if (d->lost)
        return 1;
    if (route == SEXOS_NVK_ROUTE_IDLE) {
        /* An unaccounted reply means our domain serialization was violated. */
        lose(d);
    } else if (route == SEXOS_NVK_ROUTE_QUERY) {
        d->query_status = sexos_nvk_query_receive(&d->query, type, sender, word);
        uint64_t observed = d->query.values[SEXOS_NVK_CAP_SERVICE_EPOCH];
        if (d->query_status == SEXOS_NVK_QUERY_EPOCH_CHANGED ||
            d->query_status == SEXOS_NVK_QUERY_PROTOCOL_ERROR ||
            (d->epoch && observed && observed != d->epoch) ||
            (d->observed_epoch && observed && observed != d->observed_epoch) ||
            (d->epoch && d->query_status == SEXOS_NVK_QUERY_UNAVAILABLE))
            lose(d);
        else if (d->query_status == SEXOS_NVK_QUERY_COMPLETE)
            d->epoch = observed;
    } else if (route == SEXOS_NVK_ROUTE_MEMORY) {
        sexos_nvk_memory_receive(&d->memory, type, sender, word);
        if (d->memory.step == SEXOS_NVK_MEMORY_QUARANTINED)
            lose(d);
    } else {
        enum sexos_nvk_fixture_reply_kind kind = SEXOS_NVK_FIXTURE_CREATE;
        if (route == SEXOS_NVK_ROUTE_DISPATCH)
            kind = SEXOS_NVK_FIXTURE_DISPATCH;
        if (route == SEXOS_NVK_ROUTE_POLL)
            kind = SEXOS_NVK_FIXTURE_POLL;
        d->fixture = sexos_nvk_fixture_reply(type, sender, word, kind,
            kind == SEXOS_NVK_FIXTURE_CREATE ? &d->context : 0);
        if (d->fixture == SEXOS_NVK_FIXTURE_PROTOCOL_ERROR ||
            d->fixture == SEXOS_NVK_FIXTURE_LOST ||
            (d->context && (d->context & UINT64_C(0xffffffffffff)) != d->epoch))
            lose(d);
    }
    return 1;
}
