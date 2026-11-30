/* SPDX-License-Identifier: GPL-3.0-only */
#pragma once
#include "qjs.h"

/* Apple resolves each C thread-local access through dyld. Resolve the shared
 * depth counter on entry and reuse its address in generated Wasm functions. */
#ifdef SEXJS_HOST_SETJMP
typedef struct {
  w2c_sexjs vm;
  uint32_t *depth;
} sexjs_native_instance;
#else
typedef w2c_sexjs sexjs_native_instance;
#endif

#ifdef SEXJS_CACHE_DEPTH
#define wasm_rt_call_stack_depth (*((sexjs_native_instance *)instance)->depth)
#endif
