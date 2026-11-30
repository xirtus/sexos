// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <stdlib.h>
#include "v8-array-buffer.h"

#ifdef V8_ENABLE_SANDBOX
#error "SexOS heap-backed ArrayBuffers require a V8 build with the sandbox disabled"
#endif

namespace sexos {

// Own this alongside the isolate and pass its address in
// v8::Isolate::CreateParams::array_buffer_allocator.
class ArrayBufferAllocator final : public v8::ArrayBuffer::Allocator {
 public:
  void* Allocate(size_t length) override { return calloc(1, length); }
  void* AllocateUninitialized(size_t length) override { return malloc(length); }
  void Free(void* data, size_t) override { free(data); }
};

}  // namespace sexos
