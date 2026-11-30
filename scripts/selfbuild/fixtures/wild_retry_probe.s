# SPDX-License-Identifier: GPL-3.0-only
# A call displacement holds 0f c7 18 at Wild's default layout; seed 1 moves
# .text.z before .text.pad and removes the forbidden XRSTORS opcode bytes.
.globl _start
.section .text.a,"ax",@progbits
_start:
  call helper
  ret
.section .text.pad,"ax",@progbits
  .fill 0x18c70e,1,0x90
.section .text.z,"ax",@progbits
helper:
  ret
