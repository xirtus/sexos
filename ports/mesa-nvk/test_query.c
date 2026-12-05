// SPDX-License-Identifier: MIT
#include "identity.h"
#include <assert.h>

#define IDENTITY UINT64_C(0x9d74010010de24dd)
#define GPU_SLOT UINT64_C(23)

static unsigned requests;
static uint64_t last_selector;
static uint64_t trap_status;

uint64_t
sexos_nvk_request_identity(uint64_t slot)
{
    assert(slot == GPU_SLOT);
    requests++;
    last_selector = UINT64_MAX;
    return trap_status;
}

uint64_t
sexos_nvk_request_capability(uint64_t slot, uint64_t selector)
{
    assert(slot == GPU_SLOT);
    requests++;
    last_selector = selector;
    return trap_status;
}

static uint64_t
capability(uint64_t selector, uint64_t value)
{
    return UINT64_C(0x4b10000000000000) | (selector << 48) | value;
}

static void
queue_request(struct sexos_nvk_query *query, uint64_t selector)
{
    unsigned before = requests;
    uint64_t status = UINT64_MAX;
    assert(sexos_nvk_query_enqueue(query, GPU_SLOT, &status) == SEXOS_NVK_QUERY_WAIT);
    assert(status == 0 && last_selector == selector);
    assert(sexos_nvk_query_enqueue(query, GPU_SLOT, &status) == SEXOS_NVK_QUERY_WAIT);
    assert(requests == before + 1);
}

static void
begin_snapshot(struct sexos_nvk_query *query, uint64_t epoch, const uint64_t *values)
{
    queue_request(query, SEXOS_NVK_CAP_SERVICE_EPOCH);
    uint64_t first = capability(SEXOS_NVK_CAP_SERVICE_EPOCH, epoch);
    assert(sexos_nvk_query_receive(query, 1, 52, first) == SEXOS_NVK_QUERY_WAIT);
    assert(sexos_nvk_query_receive(query, 2, 53, first) == SEXOS_NVK_QUERY_WAIT);
    assert(sexos_nvk_query_receive(query, 1, 53, first) == SEXOS_NVK_QUERY_SEND);

    queue_request(query, UINT64_MAX);
    assert(sexos_nvk_query_receive(query, 1, 53, IDENTITY) == SEXOS_NVK_QUERY_SEND);
    for (uint64_t selector = SEXOS_NVK_CAP_ENGINES; selector <= SEXOS_NVK_CAP_SYNC;
         selector++) {
        queue_request(query, selector);
        assert(sexos_nvk_query_receive(query, 1, 53,
               capability(selector, values[selector - SEXOS_NVK_CAP_ENGINES])) ==
               SEXOS_NVK_QUERY_SEND);
    }
    queue_request(query, SEXOS_NVK_CAP_SERVICE_EPOCH);
}

int
main(void)
{
    struct sexos_nvk_query query = {0};
    struct sexos_nvk_discovery snapshot = {0};
    const uint64_t epoch = UINT64_C(0x10003);
    const uint64_t values[] = {
        SEXOS_NVK_ENGINE_GRAPHICS | SEXOS_NVK_ENGINE_COMPUTE | SEXOS_NVK_ENGINE_COPY,
        UINT64_C(1) << 32, UINT64_C(2) << 30, UINT64_C(1) << 40, SEXOS_NVK_SYNC_TIMELINE,
    };
    uint64_t status = 0;
    trap_status = UINT64_MAX - 1;
    assert(sexos_nvk_query_enqueue(&query, GPU_SLOT, &status) == SEXOS_NVK_QUERY_SEND);
    assert(status == trap_status);
    assert(sexos_nvk_query_receive(&query, 1, 53, IDENTITY) == SEXOS_NVK_QUERY_SEND);
    trap_status = 0;

    begin_snapshot(&query, epoch, values);
    assert(!sexos_nvk_query_snapshot(&query, &snapshot));
    assert(sexos_nvk_query_receive(&query, 1, 53, capability(0, epoch)) ==
           SEXOS_NVK_QUERY_COMPLETE);
    assert(sexos_nvk_query_snapshot(&query, &snapshot));
    assert(snapshot.identity.vendor == 0x10de && snapshot.identity.device == 0x24dd);
    assert(snapshot.identity.chipset == 0x174 && snapshot.identity.bus == 1);
    assert(snapshot.epoch == epoch && snapshot.engines == values[0]);
    assert(snapshot.vram_bytes == values[1] && snapshot.gart_bytes == values[2]);
    assert(snapshot.va_bytes == values[3] && snapshot.sync == values[4]);
    assert(sexos_nvk_discovery_ready(&snapshot));

    query = (struct sexos_nvk_query){0};
    const uint64_t inventory_only[5] = {0};
    begin_snapshot(&query, epoch, inventory_only);
    assert(sexos_nvk_query_receive(&query, 1, 53, capability(0, epoch)) ==
           SEXOS_NVK_QUERY_COMPLETE);
    assert(sexos_nvk_query_snapshot(&query, &snapshot));
    assert(!sexos_nvk_discovery_ready(&snapshot));

    query = (struct sexos_nvk_query){0};
    begin_snapshot(&query, epoch, values);
    assert(sexos_nvk_query_receive(&query, 1, 53, capability(0, epoch + 1)) ==
           SEXOS_NVK_QUERY_EPOCH_CHANGED);
    assert(!sexos_nvk_query_snapshot(&query, &snapshot));

    query = (struct sexos_nvk_query){0};
    queue_request(&query, SEXOS_NVK_CAP_SERVICE_EPOCH);
    assert(sexos_nvk_query_receive(&query, 1, 53, capability(1, 0)) ==
           SEXOS_NVK_QUERY_PROTOCOL_ERROR);
    assert(!sexos_nvk_query_snapshot(&query, &snapshot));

    query = (struct sexos_nvk_query){0};
    queue_request(&query, SEXOS_NVK_CAP_SERVICE_EPOCH);
    assert(sexos_nvk_query_receive(&query, 1, 53, 0) == SEXOS_NVK_QUERY_UNAVAILABLE);
    assert(!sexos_nvk_query_snapshot(&query, &snapshot));

    query = (struct sexos_nvk_query){0};
    queue_request(&query, SEXOS_NVK_CAP_SERVICE_EPOCH);
    assert(sexos_nvk_query_receive(&query, 1, 53, capability(0, 0)) ==
           SEXOS_NVK_QUERY_PROTOCOL_ERROR);
    assert(!sexos_nvk_query_snapshot(&query, &snapshot));
}
