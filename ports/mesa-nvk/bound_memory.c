// SPDX-License-Identifier: MIT
#include "bound_memory.h"

enum { PAGE_SIZE = 4096, MAX_SIZE = 32768 };

int sexos_nvk_memory_begin(struct sexos_nvk_bound_memory *mem, uint64_t slot,
    enum sexos_nvk_placement placement, uint64_t bytes, uint64_t alignment)
{
    if (mem->step != SEXOS_NVK_MEMORY_EMPTY || bytes == 0 || bytes > MAX_SIZE ||
        alignment > PAGE_SIZE || (alignment & (alignment - 1)) ||
        (placement != SEXOS_NVK_VRAM && placement != SEXOS_NVK_COHERENT_SYSTEM))
        return 0;

    *mem = (struct sexos_nvk_bound_memory){
        .step = SEXOS_NVK_MEMORY_ALLOC, .placement = placement, .slot = slot,
        .size = (bytes + PAGE_SIZE - 1) & ~(uint64_t)(PAGE_SIZE - 1),
        .failure = SEXOS_NVK_RESOURCE_OK, .cleanup_failure = SEXOS_NVK_RESOURCE_OK
    };
    return 1;
}

int sexos_nvk_memory_destroy(struct sexos_nvk_bound_memory *mem)
{
    if (mem->step != SEXOS_NVK_MEMORY_BOUND)
        return 0;

    mem->step = SEXOS_NVK_MEMORY_UNBIND;
    return 1;
}

int sexos_nvk_memory_enqueue(struct sexos_nvk_bound_memory *mem, uint64_t *status)
{
    if (mem->awaiting)
        return 0;

    switch (mem->step) {
    case SEXOS_NVK_MEMORY_ALLOC:
        *status = mem->placement == SEXOS_NVK_VRAM
            ? sexos_nvk_alloc_vram(mem->slot, mem->size, PAGE_SIZE)
            : sexos_nvk_alloc_sysmem(mem->slot, mem->size, PAGE_SIZE);
        break;
    case SEXOS_NVK_MEMORY_RESERVE:
        *status = sexos_nvk_reserve_va(mem->slot, mem->size, PAGE_SIZE);
        break;
    case SEXOS_NVK_MEMORY_BIND:
        *status = sexos_nvk_map_va(mem->slot, mem->va, mem->handle);
        break;
    case SEXOS_NVK_MEMORY_UNBIND:
        *status = sexos_nvk_unmap_va(mem->slot, mem->va);
        break;
    case SEXOS_NVK_MEMORY_RELEASE:
        *status = sexos_nvk_release_va(mem->slot, mem->va);
        break;
    case SEXOS_NVK_MEMORY_FREE:
        *status = sexos_nvk_free_memory(mem->slot, mem->handle);
        break;
    default:
        return 0;
    }
    mem->awaiting = *status == 0;
    return 1;
}

int sexos_nvk_memory_receive(struct sexos_nvk_bound_memory *mem,
    uint64_t type, uint32_t sender, uint64_t word)
{
    if (!mem->awaiting)
        return 0;

    enum sexos_nvk_resource_result result;
    switch (mem->step) {
    case SEXOS_NVK_MEMORY_ALLOC:
        result = mem->placement == SEXOS_NVK_VRAM
            ? sexos_nvk_resource_reply(type, sender, word, &mem->handle)
            : sexos_nvk_sysmem_alloc_reply(type, sender, word, &mem->handle);
        break;
    case SEXOS_NVK_MEMORY_RESERVE:
        result = sexos_nvk_reserve_reply(type, sender, word, &mem->va);
        break;
    default:
        result = sexos_nvk_resource_reply(type, sender, word, 0);
        break;
    }
    if (result == SEXOS_NVK_RESOURCE_UNRELATED)
        return 0;

    mem->awaiting = 0;
    if (result != SEXOS_NVK_RESOURCE_OK) {
        if (mem->step >= SEXOS_NVK_MEMORY_UNBIND)
            mem->cleanup_failure = result;
        else
            mem->failure = result;

        if (result == SEXOS_NVK_RESOURCE_LOST ||
            result == SEXOS_NVK_RESOURCE_PROTOCOL_ERROR ||
            mem->step >= SEXOS_NVK_MEMORY_UNBIND)
            mem->step = SEXOS_NVK_MEMORY_QUARANTINED;
        else if (mem->step == SEXOS_NVK_MEMORY_ALLOC)
            mem->step = SEXOS_NVK_MEMORY_FAILED;
        else if (mem->step == SEXOS_NVK_MEMORY_RESERVE)
            mem->step = SEXOS_NVK_MEMORY_FREE;
        else
            mem->step = SEXOS_NVK_MEMORY_RELEASE;
        return 1;
    }

    switch (mem->step) {
    case SEXOS_NVK_MEMORY_ALLOC: mem->step = SEXOS_NVK_MEMORY_RESERVE; break;
    case SEXOS_NVK_MEMORY_RESERVE: mem->step = SEXOS_NVK_MEMORY_BIND; break;
    case SEXOS_NVK_MEMORY_BIND: mem->step = SEXOS_NVK_MEMORY_BOUND; break;
    case SEXOS_NVK_MEMORY_UNBIND: mem->step = SEXOS_NVK_MEMORY_RELEASE; break;
    case SEXOS_NVK_MEMORY_RELEASE:
        mem->va = 0;
        mem->step = SEXOS_NVK_MEMORY_FREE;
        break;
    case SEXOS_NVK_MEMORY_FREE:
        mem->handle = 0;
        mem->step = mem->failure == SEXOS_NVK_RESOURCE_OK
            ? SEXOS_NVK_MEMORY_RETIRED : SEXOS_NVK_MEMORY_FAILED;
        break;
    default: break;
    }
    return 1;
}
