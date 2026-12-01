// SPDX-License-Identifier: GPL-3.0-only
#include "array_buffer_allocator.h"
#include "libplatform/libplatform.h"
#include "v8.h"

static bool Check(v8::Isolate* isolate) {
  v8::Isolate::Scope isolate_scope(isolate);
  v8::HandleScope handles(isolate);
  auto context = v8::Context::New(isolate);
  v8::Context::Scope context_scope(context);
  auto source = v8::String::NewFromUtf8Literal(isolate,
      "const bytes = new Uint8Array(4097);"
      "const clean = bytes.every(x => x === 0);"
      "bytes[4096] = 42;"
      "clean && bytes[4096] === 42");
  v8::Local<v8::Script> script;
  v8::Local<v8::Value> value;
  return v8::Script::Compile(context, source).ToLocal(&script) &&
         script->Run(context).ToLocal(&value) && value->IsTrue();
}

int main() {
  v8::V8::SetFlagsFromString("--jitless");
  auto platform = v8::platform::NewDefaultPlatform();
  v8::V8::InitializePlatform(platform.get());
  if (!v8::V8::Initialize()) return 1;
  sexos::ArrayBufferAllocator allocator;
  v8::Isolate::CreateParams params;
  params.array_buffer_allocator = &allocator;
  auto* isolate = v8::Isolate::New(params);
  bool passed = Check(isolate);
  isolate->Dispose();
  v8::V8::Dispose();
  v8::V8::DisposePlatform();
  return passed ? 0 : 2;
}
