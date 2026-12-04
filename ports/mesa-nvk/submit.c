// SPDX-License-Identifier: MIT
#include "submit.h"

static uint64_t request(uint64_t slot, uint64_t op, uint64_t first, uint64_t second)
{
    register uint64_t arg1 __asm__("r10") = first;
    register uint64_t arg2 __asm__("r8") = second;
    uint64_t status = 0, opcode = 0x4e565301;
    __asm__ volatile ("syscall"
        : "+a"(status), "+S"(opcode)
        : "D"(slot), "d"(op), "r"(arg1), "r"(arg2)
        : "rcx", "r11", "memory", "cc");
    return status;
}

uint64_t sexos_nvk_create_fixture_context(uint64_t slot)
{
    return request(slot, 1, 1, 0);
}

uint64_t sexos_nvk_dispatch_add_one(uint64_t slot, uint64_t context)
{
    return request(slot, 2, context, 1);
}

uint64_t sexos_nvk_poll_fixture_point(uint64_t slot, uint64_t context)
{
    return request(slot, 3, context, 1);
}
