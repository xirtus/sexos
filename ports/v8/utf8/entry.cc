// SPDX-License-Identifier: GPL-3.0-only
#include <stdint.h>

extern "C" int probe_utf8(const uint8_t*, unsigned);

static int run() {
  constexpr uint8_t bytes[] = {'x', 0, 0xc3, 0xa9, 0xe2, 0x82, 0xac,
                               0xf0, 0x9f, 0x99, 0x82};
  return probe_utf8(bytes, sizeof(bytes));
}

#ifdef SEXOS_GUEST
extern "C" [[noreturn]] void _start() {
  // sex_pdx::paging::SYS_TASK_FINISH, with reason in rdi.
  asm volatile("syscall" : : "a"(62UL), "D"(static_cast<unsigned long>(run()))
               : "rcx", "r11", "memory");
  __builtin_trap();
}
#else
int main() { return run(); }
#endif
