// SPDX-License-Identifier: MIT
#include "listen.h"
#include "mesa-port/sexos-enumerate.h"
#include <assert.h>

enum { SLOT = 23, OWNER = 5 };
#define CONTEXT UINT64_C(0x4e53000000000001)
#define CAP(s, v) (UINT64_C(0x4b10000000000000) | ((uint64_t)(s) << 48) | (v))
static struct sexos_nvk_dispatcher d;
static uint64_t status;
static unsigned sent, listens;
static struct sexos_nvk_message inbox;
static uint64_t expected_size = 4096;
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
    assert(bytes == expected_size && align == 4096);
    return enqueue(slot);
}
uint64_t sexos_nvk_reserve_va(uint64_t slot, uint64_t bytes, uint64_t align)
{
    assert(bytes == expected_size && align == 4096);
    return enqueue(slot);
}
uint64_t sexos_nvk_map_va(uint64_t slot, uint64_t va, uint64_t handle)
{
    assert(va == 0x02000000 && handle == expected_handle);
    return enqueue(slot);
}
/* Last-reference teardown must target the same private object and VA. */
uint64_t sexos_nvk_unmap_va(uint64_t s, uint64_t v) { assert(v == 0x02000000); return enqueue(s); }
uint64_t sexos_nvk_free_memory(uint64_t s, uint64_t h) { assert(h == expected_handle); return enqueue(s); }
uint64_t sexos_nvk_release_va(uint64_t s, uint64_t v) { assert(v == 0x02000000); return enqueue(s); }
uint64_t sexos_nvk_alloc_sysmem(uint64_t slot, uint64_t bytes, uint64_t align)
{
    assert(bytes == expected_size && align == 4096 && d.memory.placement == SEXOS_NVK_COHERENT_SYSTEM);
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

struct scripted_discovery {
    const uint64_t *words;
    unsigned count, index;
};

static int pump_discovery(void *context)
{
    struct scripted_discovery *script = context;
    if (script->count == script->index)
        return 0;
    receive(script->words[script->index++]);
    return 1;
}

static void test_instance_probe(void)
{
    uint64_t replies[] = {
        CAP(0, 1), UINT64_C(0x9d74010010de24dd), CAP(1, 0), CAP(2, 0),
        CAP(3, 0), CAP(4, 0), CAP(5, 0), CAP(0, 1)
    };
    struct scripted_discovery script = {replies, 1, 0};
    struct nvk_sexos_inbox binding = {&d, OWNER + 1, pump_discovery, &script};
    reset();
    nvk_sexos_set_inbox(&binding);
    assert(nvk_sexos_probe_inbox() == NVK_SEXOS_ERROR);
    assert(script.index == 0 && d.pending == SEXOS_NVK_ROUTE_IDLE);
    binding.task = OWNER;
    assert(nvk_sexos_probe_inbox() == NVK_SEXOS_ERROR);
    assert(script.index == 1 && d.pending == SEXOS_NVK_ROUTE_QUERY);
    script.count = 8;
    assert(nvk_sexos_probe_inbox() == NVK_SEXOS_EMPTY);
    assert(d.query_status == SEXOS_NVK_QUERY_COMPLETE && d.epoch == 1);
    script.index = 0;
    replies[2] = CAP(1, 21);
    replies[3] = CAP(2, 4096);
    replies[4] = CAP(3, 4096);
    replies[5] = CAP(4, UINT64_C(1) << 32);
    replies[6] = CAP(5, 1);
    assert(nvk_sexos_probe_inbox() == NVK_SEXOS_ELIGIBLE);
    script.index = 0;
    replies[7] = CAP(0, 2);
    assert(nvk_sexos_probe_inbox() == NVK_SEXOS_ERROR && d.lost);
    nvk_sexos_set_inbox(0);
    assert(nvk_sexos_probe_inbox() == NVK_SEXOS_ERROR);
}

static void open_sysmem_pool(void)
{
    discover();
    expected_size = 8 * 4096;
    expected_handle = UINT64_C(0x100000002);
    assert(sexos_nvk_memory_begin(&d.memory, SLOT, SEXOS_NVK_COHERENT_SYSTEM, expected_size, 4096));
    issue(SEXOS_NVK_ROUTE_MEMORY);
    receive(expected_handle);
    issue(SEXOS_NVK_ROUTE_MEMORY);
    receive(0x02000000);
    issue(SEXOS_NVK_ROUTE_MEMORY);
    receive(0);
    assert(sexos_nvk_pool_open(&d, OWNER));
    assert(!sexos_nvk_pool_open(&d, OWNER));
}

static void test_owned_slices(void)
{
    struct sexos_nvk_slice first, middle, last, replacement;
    struct sexos_nvk_private_binding b;
    open_sysmem_pool();
    assert(!sexos_nvk_pool_alloc(&d, OWNER, 0, 0, &first));
    assert(!sexos_nvk_pool_alloc(&d, OWNER, UINT64_MAX, 0, &first));
    assert(!sexos_nvk_pool_alloc(&d, OWNER, 1, 3, &first));
    assert(!sexos_nvk_pool_alloc(&d, OWNER + 1, 1, 0, &first));
    assert(sexos_nvk_pool_alloc(&d, OWNER, 1, 64, &first));
    assert(sexos_nvk_pool_alloc(&d, OWNER, 4097, 4096, &middle));
    assert(sexos_nvk_pool_alloc(&d, OWNER, 5 * 4096, 0, &last));
    assert(!sexos_nvk_pool_alloc(&d, OWNER, 1, 0, &replacement));
    assert(sexos_nvk_slice_binding(&d, OWNER, first, &b) && b.va == 0x02000000 && b.size == 4096);
    assert(sexos_nvk_slice_binding(&d, OWNER, middle, &b) && b.va == 0x02001000 && b.size == 8192);
    assert(sexos_nvk_slice_binding(&d, OWNER, last, &b) && b.va == 0x02003000 && b.size == 5 * 4096);
    struct sexos_nvk_dispatcher other = {0};
    assert(!sexos_nvk_slice_free(&other, OWNER, middle));
    assert(sexos_nvk_slice_free(&d, OWNER, middle));
    assert(!sexos_nvk_pool_alloc(&d, OWNER, 8193, 0, &replacement));
    assert(sexos_nvk_pool_alloc(&d, OWNER, 8192, 0, &replacement));
    assert(!sexos_nvk_slice_binding(&d, OWNER, middle, &b));
    assert(!sexos_nvk_slice_free(&d, OWNER, middle));
    assert(sexos_nvk_pool_close(&d, OWNER));
    assert(!sexos_nvk_pool_alloc(&d, OWNER, 1, 0, &middle));
    assert(sexos_nvk_slice_free(&d, OWNER, last));
    assert(sexos_nvk_slice_free(&d, OWNER, first));
    assert(sexos_nvk_slice_binding(&d, OWNER, replacement, &b));
    assert(sexos_nvk_slice_free(&d, OWNER, replacement));
    assert(d.memory.step == SEXOS_NVK_MEMORY_UNBIND && !d.object.refs);
    for (unsigned i = 0; i < 3; i++) {
        issue(SEXOS_NVK_ROUTE_MEMORY);
        receive(0);
    }
    assert(d.memory.step == SEXOS_NVK_MEMORY_RETIRED);

    open_sysmem_pool();
    assert(sexos_nvk_pool_alloc(&d, OWNER, 32768, 0, &first));
    sexos_nvk_dispatcher_observe_epoch(&d, OWNER, 2);
    assert(!sexos_nvk_slice_binding(&d, OWNER, first, &b));
    assert(sexos_nvk_slice_free(&d, OWNER, first));
    assert(sexos_nvk_pool_close(&d, OWNER));
    assert(!d.object.refs && d.memory.step == SEXOS_NVK_MEMORY_QUARANTINED);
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
    struct sexos_nvk_memory_object *vram_obj = sexos_nvk_memory_publish(&d, OWNER);
    assert(vram_obj && sexos_nvk_object_ref(&d, OWNER, vram_obj));
    issue(SEXOS_NVK_ROUTE_POLL);
    receive(0);
    assert(d.fixture == SEXOS_NVK_FIXTURE_PENDING);
    issue(SEXOS_NVK_ROUTE_POLL);
    sexos_nvk_dispatcher_observe_epoch(&d, OWNER, 2);
    receive(1);
    assert(d.lost && d.fixture == SEXOS_NVK_FIXTURE_LOST && !d.context);
    assert(d.memory.step == SEXOS_NVK_MEMORY_QUARANTINED);
    struct sexos_nvk_private_binding binding = {0};
    assert(!sexos_nvk_object_private_binding(&d, OWNER, vram_obj, &binding));
    assert(!sexos_nvk_object_ref(&d, OWNER, vram_obj));
    assert(sexos_nvk_object_unref(&d, OWNER, vram_obj));
    assert(sexos_nvk_object_unref(&d, OWNER, vram_obj));
    assert(!sexos_nvk_object_unref(&d, OWNER, vram_obj));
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
    struct sexos_nvk_memory_object *obj = sexos_nvk_memory_publish(&d, OWNER);
    assert(obj && obj->refs == 1 && obj->epoch == 1);
    assert(!sexos_nvk_memory_publish(&d, OWNER));
    assert(sexos_nvk_object_ref(&d, OWNER, obj));
    assert(sexos_nvk_object_private_binding(&d, OWNER, obj, &binding));
    assert(binding.va == 0x02000000 && binding.size == 4096 && binding.bind_alignment == 4096);
    struct sexos_nvk_dispatcher other = {0};
    assert(sexos_nvk_dispatcher_init(&other, OWNER, SLOT));
    assert(!sexos_nvk_object_ref(&other, OWNER, obj));
    assert(!sexos_nvk_object_unref(&other, OWNER, obj));
    assert(!sexos_nvk_object_unref(&d, OWNER + 1, obj));
    assert(sexos_nvk_object_unref(&d, OWNER, obj) && obj->refs == 1);
    assert(d.memory.step == SEXOS_NVK_MEMORY_BOUND);
    assert(sexos_nvk_object_unref(&d, OWNER, obj) && !obj->refs);
    assert(!sexos_nvk_object_private_binding(&d, OWNER, obj, &binding));
    assert(!sexos_nvk_object_ref(&d, OWNER, obj));
    assert(!sexos_nvk_object_unref(&d, OWNER, obj));
    assert(d.memory.step == SEXOS_NVK_MEMORY_UNBIND);
    issue(SEXOS_NVK_ROUTE_MEMORY);
    receive(0);
    assert(d.memory.step == SEXOS_NVK_MEMORY_RELEASE);
    issue(SEXOS_NVK_ROUTE_MEMORY);
    receive(0);
    assert(d.memory.step == SEXOS_NVK_MEMORY_FREE);
    issue(SEXOS_NVK_ROUTE_MEMORY);
    receive(0);
    assert(d.memory.step == SEXOS_NVK_MEMORY_RETIRED);
    test_owned_slices();
    test_instance_probe();
    return 0;
}
