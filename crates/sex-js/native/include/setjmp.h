/* SexOS native QuickJS: the runtime unwinds traps with __builtin_setjmp/longjmp. */
#pragma once
#ifdef SEXJS_HOST_SETJMP
#include_next <setjmp.h>
#else
typedef void *jmp_buf[5];
#endif
