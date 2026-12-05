// SPDX-License-Identifier: MIT
#include "resource.h"

static uint64_t request(uint64_t slot, uint64_t op, uint64_t first, uint64_t second)
{
    register uint64_t arg1 __asm__("r10") = first;
    register uint64_t arg2 __asm__("r8") = second;
    uint64_t status = 0, opcode = 0x4e565201;
    __asm__ volatile ("syscall"
        : "+a"(status), "+S"(opcode)
        : "D"(slot), "d"(op), "r"(arg1), "r"(arg2)
        : "rcx", "r11", "memory", "cc");
    return status;
}

uint64_t sexos_nvk_alloc_vram(uint64_t slot, uint64_t bytes, uint64_t align)
{
    return request(slot, 1, bytes, align);
}

uint64_t sexos_nvk_alloc_sysmem(uint64_t slot, uint64_t bytes, uint64_t align)
{
    return request(slot, 7, bytes, align);
}

uint64_t sexos_nvk_free_memory(uint64_t slot, uint64_t handle)
{
    return request(slot, 2, handle, 0);
}

uint64_t sexos_nvk_free_vram(uint64_t slot, uint64_t handle)
{
    return sexos_nvk_free_memory(slot, handle);
}

uint64_t sexos_nvk_reserve_va(uint64_t slot, uint64_t bytes, uint64_t align)
{
    return request(slot, 3, bytes, align);
}

uint64_t sexos_nvk_map_va(uint64_t slot, uint64_t va, uint64_t handle)
{
    return request(slot, 4, va, handle);
}

uint64_t sexos_nvk_unmap_va(uint64_t slot, uint64_t va)
{
    return request(slot, 5, va, 0);
}

uint64_t sexos_nvk_release_va(uint64_t slot, uint64_t va)
{
    return request(slot, 6, va, 0);
}
