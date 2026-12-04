// SPDX-License-Identifier: MIT
#include "bound_memory.h"
#include <assert.h>

static const uint64_t va = 0x02000000, vram = 0x100000001, sysmem = 0x100000002;
static struct sexos_nvk_bound_memory mem;
static uint64_t enqueue_status;
static unsigned sends;
static enum sexos_nvk_memory_step sent;

static uint64_t record(uint64_t slot, enum sexos_nvk_memory_step step)
{
    assert(slot == 12 && mem.step == step);
    sent = step;
    sends++;
    return enqueue_status;
}

uint64_t sexos_nvk_alloc_vram(uint64_t slot, uint64_t bytes, uint64_t align)
{
    assert(bytes == 8192 && align == 4096 && mem.placement == SEXOS_NVK_VRAM);
    return record(slot, SEXOS_NVK_MEMORY_ALLOC);
}

uint64_t sexos_nvk_alloc_sysmem(uint64_t slot, uint64_t bytes, uint64_t align)
{
    assert(bytes == 8192 && align == 4096 && mem.placement == SEXOS_NVK_COHERENT_SYSTEM);
    return record(slot, SEXOS_NVK_MEMORY_ALLOC);
}

uint64_t sexos_nvk_reserve_va(uint64_t slot, uint64_t bytes, uint64_t align)
{
    assert(bytes == 8192 && align == 4096);
    return record(slot, SEXOS_NVK_MEMORY_RESERVE);
}

uint64_t sexos_nvk_map_va(uint64_t slot, uint64_t addr, uint64_t handle)
{
    assert(addr == va && handle == (mem.placement == SEXOS_NVK_VRAM ? vram : sysmem));
    return record(slot, SEXOS_NVK_MEMORY_BIND);
}

uint64_t sexos_nvk_unmap_va(uint64_t slot, uint64_t addr)
{
    assert(addr == va);
    return record(slot, SEXOS_NVK_MEMORY_UNBIND);
}

uint64_t sexos_nvk_release_va(uint64_t slot, uint64_t addr)
{
    assert(addr == va);
    return record(slot, SEXOS_NVK_MEMORY_RELEASE);
}

uint64_t sexos_nvk_free_memory(uint64_t slot, uint64_t handle)
{
    assert(handle == (mem.placement == SEXOS_NVK_VRAM ? vram : sysmem));
    return record(slot, SEXOS_NVK_MEMORY_FREE);
}

static void begin(enum sexos_nvk_placement placement)
{
    mem = (struct sexos_nvk_bound_memory){0};
    assert(sexos_nvk_memory_begin(&mem, 12, placement, 4097, 256));
}

static void reply(enum sexos_nvk_memory_step step, uint64_t word)
{
    unsigned before = sends;
    uint64_t status;
    assert(sexos_nvk_memory_enqueue(&mem, &status) && status == 0);
    assert(sent == step && mem.awaiting);
    assert(!sexos_nvk_memory_receive(&mem, 1, 54, word));
    assert(!sexos_nvk_memory_enqueue(&mem, &status));
    assert(sends == before + 1);
    assert(sexos_nvk_memory_receive(&mem, 1, 53, word));
    assert(!sexos_nvk_memory_receive(&mem, 1, 53, word));
}

int main(void)
{
    uint64_t status;
    assert(!sexos_nvk_memory_begin(&mem, 12, SEXOS_NVK_VRAM, UINT64_MAX, 0));
    assert(!sexos_nvk_memory_begin(&mem, 12, SEXOS_NVK_VRAM, 0, 0));
    assert(!sexos_nvk_memory_begin(&mem, 12, SEXOS_NVK_VRAM, 32768, 3));
    assert(!sexos_nvk_memory_begin(&mem, 12, SEXOS_NVK_VRAM, 1, 8192));
    for (int placement = SEXOS_NVK_VRAM; placement <= SEXOS_NVK_COHERENT_SYSTEM; placement++) {
        begin(placement);
        enqueue_status = 1;
        assert(sexos_nvk_memory_enqueue(&mem, &status) && status == 1 && !mem.awaiting);
        enqueue_status = 0;
        reply(SEXOS_NVK_MEMORY_ALLOC, placement == SEXOS_NVK_VRAM ? vram : sysmem);
        reply(SEXOS_NVK_MEMORY_RESERVE, va);
        reply(SEXOS_NVK_MEMORY_BIND, 0);
        assert(mem.step == SEXOS_NVK_MEMORY_BOUND && mem.va == va);
        assert(!sexos_nvk_memory_enqueue(&mem, &status));
        assert(sexos_nvk_memory_destroy(&mem) && !sexos_nvk_memory_destroy(&mem));
        reply(SEXOS_NVK_MEMORY_UNBIND, 0);
        reply(SEXOS_NVK_MEMORY_RELEASE, 0);
        reply(SEXOS_NVK_MEMORY_FREE, 0);
        assert(mem.step == SEXOS_NVK_MEMORY_RETIRED && !mem.va && !mem.handle);
    }

    begin(SEXOS_NVK_VRAM);
    reply(SEXOS_NVK_MEMORY_ALLOC, UINT64_MAX - 2);
    assert(mem.step == SEXOS_NVK_MEMORY_FAILED && mem.failure == SEXOS_NVK_RESOURCE_UNAVAILABLE);

    begin(SEXOS_NVK_VRAM);
    reply(SEXOS_NVK_MEMORY_ALLOC, vram);
    reply(SEXOS_NVK_MEMORY_RESERVE, UINT64_MAX - 3);
    reply(SEXOS_NVK_MEMORY_FREE, 0);
    assert(mem.step == SEXOS_NVK_MEMORY_FAILED && mem.failure == SEXOS_NVK_RESOURCE_BUSY);

    begin(SEXOS_NVK_VRAM);
    reply(SEXOS_NVK_MEMORY_ALLOC, vram);
    reply(SEXOS_NVK_MEMORY_RESERVE, va);
    reply(SEXOS_NVK_MEMORY_BIND, UINT64_MAX - 1);
    reply(SEXOS_NVK_MEMORY_RELEASE, 0);
    reply(SEXOS_NVK_MEMORY_FREE, UINT64_MAX - 4);
    assert(mem.step == SEXOS_NVK_MEMORY_QUARANTINED && mem.failure == SEXOS_NVK_RESOURCE_INVALID);
    assert(mem.cleanup_failure == SEXOS_NVK_RESOURCE_LOST && mem.handle == vram);
    assert(!sexos_nvk_memory_enqueue(&mem, &status));

    begin(SEXOS_NVK_COHERENT_SYSTEM);
    reply(SEXOS_NVK_MEMORY_ALLOC, vram);
    assert(mem.step == SEXOS_NVK_MEMORY_QUARANTINED && mem.failure == SEXOS_NVK_RESOURCE_PROTOCOL_ERROR);
    return 0;
}
