// SPDX-License-Identifier: MIT
#include "listen.h"

int sexos_nvk_listen_default(struct sexos_nvk_message *out)
{
    /* PDX_TRY_LISTEN, as in sex-pdx pdx_try_listen_raw(0). */
    uint64_t type = 28, task = 0, pd, arg0;
    register uint64_t arg1 __asm__("r10");
    register uint64_t arg2 __asm__("r8");
    __asm__ volatile ("syscall"
        : "+a"(type), "+D"(task), "=S"(pd), "=d"(arg0), "=r"(arg1), "=r"(arg2)
        : : "rcx", "r11", "memory", "cc");
    if (!type)
        return 0;
    *out = (struct sexos_nvk_message){
        .type = type, .arg0 = arg0, .arg1 = arg1, .arg2 = arg2,
        .sender_pd = (uint32_t)pd, .sender_task = task <= UINT32_MAX ? (uint32_t)task : 0
    };
    return 1;
}
