// SPDX-License-Identifier: MIT
#include "identity.h"

enum query_step {
    FIRST_EPOCH, IDENTITY, FIRST_CAPABILITY,
    LAST_CAPABILITY = FIRST_CAPABILITY + SEXOS_NVK_CAP_SYNC - SEXOS_NVK_CAP_ENGINES,
    LAST_EPOCH,
    COMPLETE,
    UNAVAILABLE,
    BAD_REPLY,
    EPOCH_CHANGED
};

static enum sexos_nvk_query_status
query_status(const struct sexos_nvk_query *query)
{
    switch (query->step) {
    case COMPLETE:
        return SEXOS_NVK_QUERY_COMPLETE;
    case UNAVAILABLE:
        return SEXOS_NVK_QUERY_UNAVAILABLE;
    case BAD_REPLY:
        return SEXOS_NVK_QUERY_PROTOCOL_ERROR;
    case EPOCH_CHANGED:
        return SEXOS_NVK_QUERY_EPOCH_CHANGED;
    default:
        return query->awaiting_reply ? SEXOS_NVK_QUERY_WAIT : SEXOS_NVK_QUERY_SEND;
    }
}

static uint64_t
query_selector(uint8_t step)
{
    if (step == FIRST_EPOCH || step == LAST_EPOCH)
        return SEXOS_NVK_CAP_SERVICE_EPOCH;
    return SEXOS_NVK_CAP_ENGINES + step - FIRST_CAPABILITY;
}

enum sexos_nvk_query_status
sexos_nvk_query_enqueue(struct sexos_nvk_query *query, uint64_t endpoint_slot,
                        uint64_t *enqueue_status)
{
    enum sexos_nvk_query_status state = query_status(query);
    if (state != SEXOS_NVK_QUERY_SEND)
        return state;

    if (query->step == IDENTITY)
        *enqueue_status = sexos_nvk_request_identity(endpoint_slot);
    else
        *enqueue_status = sexos_nvk_request_capability(endpoint_slot,
                                                       query_selector(query->step));
    query->awaiting_reply = *enqueue_status == 0;
    return query_status(query);
}

enum sexos_nvk_query_status
sexos_nvk_query_receive(struct sexos_nvk_query *query, uint64_t message_type,
                        uint32_t sender_pd, uint64_t word)
{
    if (!query->awaiting_reply)
        return query_status(query);

    uint64_t value = 0;
    uint64_t selector = SEXOS_NVK_CAP_SERVICE_EPOCH;
    enum sexos_nvk_reply reply;
    if (query->step == IDENTITY) {
        reply = sexos_nvk_read_identity(message_type, sender_pd, word,
                                       &query->identity);
    } else {
        selector = query_selector(query->step);
        reply = sexos_nvk_read_capability(message_type, sender_pd, selector,
                                         word, &value);
    }
    if (reply == SEXOS_NVK_UNRELATED)
        return SEXOS_NVK_QUERY_WAIT;

    query->awaiting_reply = 0;
    if (reply == SEXOS_NVK_UNAVAILABLE) {
        query->step = UNAVAILABLE;
    } else if (reply != SEXOS_NVK_OBSERVED ||
               (query->step == FIRST_EPOCH && value == 0)) {
        query->step = BAD_REPLY;
    } else if (query->step == LAST_EPOCH && value != query->values[selector]) {
        query->step = EPOCH_CHANGED;
    } else {
        if (query->step != IDENTITY)
            query->values[selector] = value;
        query->step++;
    }
    return query_status(query);
}

int
sexos_nvk_query_snapshot(const struct sexos_nvk_query *query,
                         struct sexos_nvk_discovery *out)
{
    if (query->step != COMPLETE)
        return 0;

    *out = (struct sexos_nvk_discovery){
        .identity = query->identity,
        .version = SEXOS_NVK_CAPABILITY_VERSION,
        .epoch = query->values[SEXOS_NVK_CAP_SERVICE_EPOCH],
        .engines = query->values[SEXOS_NVK_CAP_ENGINES],
        .vram_bytes = query->values[SEXOS_NVK_CAP_VRAM_BYTES],
        .gart_bytes = query->values[SEXOS_NVK_CAP_GART_BYTES],
        .va_bytes = query->values[SEXOS_NVK_CAP_VA_BYTES],
        .sync = query->values[SEXOS_NVK_CAP_SYNC],
    };
    return 1;
}
