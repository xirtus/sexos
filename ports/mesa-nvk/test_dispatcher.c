// SPDX-License-Identifier: MIT
#include "listen.h"
#include <assert.h>

enum { SLOT = 23, OWNER = 5 };
#define CONTEXT UINT64_C(0x4e53000000000001)
#define CAP(s, v) (UINT64_C(0x4b10000000000000) | ((uint64_t)(s) << 48) | (v))
static struct sexos_nvk_dispatcher d;
static uint64_t status;
static unsigned sent, listens;
static struct sexos_nvk_message inbox;
static uint64_t expected_handle = UINT64_C(0x100000001);

int sexos_nvk_listen_default(struct sexos_nvk_message *out)
{
    listens++;
    if (!inbox.type)
        return 0;
    *out = inbox;
    inbox.type = 0;
    return 1;
}

static uint64_t enqueue(uint64_t slot)
{
    assert(slot == SLOT);
    sent++;
    return status;
}

uint64_t sexos_nvk_request_capability(uint64_t slot, uint64_t selector)
{
    assert(selector <= 5);
    return enqueue(slot);
}
uint64_t sexos_nvk_request_identity(uint64_t slot) { return enqueue(slot); }
uint64_t sexos_nvk_create_fixture_context(uint64_t slot) { return enqueue(slot); }
uint64_t sexos_nvk_dispatch_add_one(uint64_t slot, uint64_t context)
{
    assert(context == CONTEXT);
    return enqueue(slot);
}
uint64_t sexos_nvk_poll_fixture_point(uint64_t slot, uint64_t context)
{
    assert(context == CONTEXT);
    return enqueue(slot);
}
uint64_t sexos_nvk_alloc_vram(uint64_t slot, uint64_t bytes, uint64_t align)
{
    assert(bytes == 4096 && align == 4096);
    return enqueue(slot);
}
uint64_t sexos_nvk_reserve_va(uint64_t slot, uint64_t bytes, uint64_t align)
{
    assert(bytes == 4096 && align == 4096);
    return enqueue(slot);
}
uint64_t sexos_nvk_map_va(uint64_t slot, uint64_t va, uint64_t handle)
{
    assert(va == 0x02000000 && handle == expected_handle);
    return enqueue(slot);
}
/* The following operations must never be reached in these scenarios. */
uint64_t sexos_nvk_unmap_va(uint64_t s, uint64_t v) { (void)s; (void)v; assert(0); }
uint64_t sexos_nvk_free_memory(uint64_t s, uint64_t h) { (void)s; (void)h; assert(0); }
uint64_t sexos_nvk_release_va(uint64_t s, uint64_t v) { (void)s; (void)v; assert(0); }
uint64_t sexos_nvk_alloc_sysmem(uint64_t slot, uint64_t bytes, uint64_t align)
{
    assert(bytes == 4096 && align == 4096 && d.memory.placement == SEXOS_NVK_COHERENT_SYSTEM);
    return enqueue(slot);
}

static void reset(void)
{
    d = (struct sexos_nvk_dispatcher){0};
    assert(sexos_nvk_dispatcher_init(&d, OWNER, SLOT));
    assert(!sexos_nvk_dispatcher_init(&d, OWNER, SLOT));
}
static void receive(uint64_t word)
{
    assert(sexos_nvk_dispatcher_receive(&d, OWNER, 1, 53, word));
}
static void issue(enum sexos_nvk_route route)
{
    unsigned before = sent;
    assert(sexos_nvk_dispatcher_send(&d, OWNER, route) == SEXOS_NVK_SENT);
    assert(sent == before + 1);
}
static void query_word(uint64_t word)
{
    issue(SEXOS_NVK_ROUTE_QUERY);
    receive(word);
}
static void discover(void)
{
    reset();
    assert(sexos_nvk_dispatcher_send(&d, OWNER, SEXOS_NVK_ROUTE_CREATE) == SEXOS_NVK_DENIED);
    query_word(CAP(0, 1));
    query_word(UINT64_C(0x9d74010010de24dd));
    for (unsigned i = 1; i <= 5; i++)
        query_word(CAP(i, 0));
    query_word(CAP(0, 1));
    assert(d.query_status == SEXOS_NVK_QUERY_COMPLETE && d.epoch == 1);
}

int main(void)
{
    discover();
    assert(sexos_nvk_memory_begin(&d.memory, SLOT, SEXOS_NVK_VRAM, 4096, 4096));
    issue(SEXOS_NVK_ROUTE_MEMORY);
    unsigned before = sent;
    assert(sexos_nvk_dispatcher_send(&d, OWNER, SEXOS_NVK_ROUTE_CREATE) == SEXOS_NVK_OCCUPIED);
    assert(sexos_nvk_dispatcher_send(&d, OWNER + 1, SEXOS_NVK_ROUTE_QUERY) == SEXOS_NVK_DENIED);
    assert(!sexos_nvk_dispatcher_receive(&d, OWNER + 1, 1, 53, 0));
    assert(!sexos_nvk_dispatcher_receive(&d, OWNER, 1, 52, 0));
    assert(!sexos_nvk_dispatcher_receive(&d, OWNER, 2, 53, 0));
    assert(sent == before && d.pending == SEXOS_NVK_ROUTE_MEMORY);
    receive(UINT64_C(0x100000001));
    issue(SEXOS_NVK_ROUTE_CREATE);
    receive(CONTEXT);
    issue(SEXOS_NVK_ROUTE_MEMORY);
    receive(0x02000000);
    status = 7;
    assert(sexos_nvk_dispatcher_send(&d, OWNER, SEXOS_NVK_ROUTE_DISPATCH) == SEXOS_NVK_RETRY);
    assert(d.enqueue_status == 7 && d.pending == SEXOS_NVK_ROUTE_IDLE);
    status = 0;
    issue(SEXOS_NVK_ROUTE_DISPATCH);
    receive(1);
    assert(d.fixture == SEXOS_NVK_FIXTURE_ACCEPTED);
    issue(SEXOS_NVK_ROUTE_MEMORY);
    receive(0);
    assert(d.memory.step == SEXOS_NVK_MEMORY_BOUND);
    issue(SEXOS_NVK_ROUTE_POLL);
    receive(0);
    assert(d.fixture == SEXOS_NVK_FIXTURE_PENDING);
    issue(SEXOS_NVK_ROUTE_POLL);
    sexos_nvk_dispatcher_observe_epoch(&d, OWNER, 2);
    receive(1);
    assert(d.lost && d.fixture == SEXOS_NVK_FIXTURE_LOST && !d.context);
    assert(d.memory.step == SEXOS_NVK_MEMORY_QUARANTINED);
    assert(sexos_nvk_dispatcher_send(&d, OWNER, SEXOS_NVK_ROUTE_QUERY) == SEXOS_NVK_DENIED);

    discover();
    issue(SEXOS_NVK_ROUTE_CREATE);
    receive(CONTEXT + 1);
    assert(d.lost && !d.context);
    discover();
    query_word(CAP(0, 2));
    assert(d.lost);
    discover();
    receive(1);
    assert(d.lost);
    reset();
    issue(SEXOS_NVK_ROUTE_QUERY);
    sexos_nvk_dispatcher_observe_epoch(&d, OWNER, 2);
    receive(CAP(0, 1));
    assert(d.lost);
    discover();
    struct sexos_nvk_message message;
    assert(sexos_nvk_runtime_poll(&d, OWNER + 1, &message) == SEXOS_NVK_PUMP_DENIED);
    assert(listens == 0);
    assert(sexos_nvk_zero_page_begin(&d, OWNER + 1) == SEXOS_NVK_DENIED);
    assert(d.memory.step == SEXOS_NVK_MEMORY_EMPTY);
    expected_handle = UINT64_C(0x100000002);
    status = 7;
    assert(sexos_nvk_zero_page_begin(&d, OWNER) == SEXOS_NVK_RETRY);
    status = 0;
    issue(SEXOS_NVK_ROUTE_MEMORY);
    assert(sexos_nvk_runtime_poll(&d, OWNER, &message) == SEXOS_NVK_PUMP_EMPTY);
    assert(d.pending == SEXOS_NVK_ROUTE_MEMORY);
    inbox = (struct sexos_nvk_message){8, 1, 2, 3, 91, 78};
    assert(sexos_nvk_runtime_poll(&d, OWNER, &message) == SEXOS_NVK_PUMP_FORWARD);
    assert(message.type == 8 && message.arg0 == 1 && message.arg1 == 2 &&
           message.arg2 == 3 && message.sender_pd == 91 && message.sender_task == 78);
    assert(d.pending == SEXOS_NVK_ROUTE_MEMORY);
    inbox = (struct sexos_nvk_message){1, expected_handle, 0, 0, 53, 7};
    assert(sexos_nvk_runtime_poll(&d, OWNER, &message) == SEXOS_NVK_PUMP_HANDLED);
    issue(SEXOS_NVK_ROUTE_MEMORY);
    receive(0x02000000);
    issue(SEXOS_NVK_ROUTE_MEMORY);
    receive(0);
    assert(d.memory.step == SEXOS_NVK_MEMORY_BOUND && d.memory.va == 0x02000000);
    assert(sexos_nvk_zero_page_begin(&d, OWNER) == SEXOS_NVK_DENIED);
    return 0;
}
