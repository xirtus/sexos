// SPDX-License-Identifier: MIT
#include "identity.h"

// Native x86-64 SexOS pdx_call ABI (crates/sex-pdx/src/lib.rs).
uint64_t
sexos_nvk_request_identity(uint64_t endpoint_slot)
{
    uint64_t status = 0;
    uint64_t opcode = 0x4e564901;
    register uint64_t arg1 __asm__("r10") = 0;
    register uint64_t arg2 __asm__("r8") = 0;
    __asm__ volatile ("syscall"
        : "+a"(status), "+S"(opcode)
        : "D"(endpoint_slot), "d"(UINT64_C(1)), "r"(arg1), "r"(arg2)
        : "rcx", "r11", "memory", "cc");
    return status;
}

uint64_t
sexos_nvk_request_capability(uint64_t endpoint_slot, uint64_t selector)
{
    uint64_t status = 0;
    uint64_t opcode = 0x4e564301;
    register uint64_t arg1 __asm__("r10") = selector;
    register uint64_t arg2 __asm__("r8") = 0;
    __asm__ volatile ("syscall"
        : "+a"(status), "+S"(opcode)
        : "D"(endpoint_slot), "d"(SEXOS_NVK_CAPABILITY_VERSION), "r"(arg1), "r"(arg2)
        : "rcx", "r11", "memory", "cc");
    return status;
}
