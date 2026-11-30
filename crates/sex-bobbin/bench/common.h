// SPDX-License-Identifier: GPL-3.0-only
// Shared helpers for the CUDA-C ports of Zebra's kernels. Built with clang-18 and
// ptxas (no CUDA SDK), so only clang NVPTX builtins are used.
#pragma once
#define G extern "C" __attribute__((global))
#define SHARED __attribute__((shared))
#define DEV static __attribute__((device)) inline
typedef unsigned u32;

#define TID_X() ((u32)__nvvm_read_ptx_sreg_tid_x())
#define TID_Y() ((u32)__nvvm_read_ptx_sreg_tid_y())
#define CTAID_X() ((u32)__nvvm_read_ptx_sreg_ctaid_x())
#define BARRIER() __nvvm_bar_sync(0)

// Approximate special-function ops, matching what Bobbin emits (MUFU.EX2/RSQ/RCP/SIN/COS).
DEV float fast_exp(float x) { return __nvvm_ex2_approx_f(x * 1.4426950408889634f); }
DEV float fast_rsqrt(float x) { return __nvvm_rsqrt_approx_f(x); }
DEV float fast_div(float a, float b) { return a * __nvvm_rcp_approx_ftz_f(b); }

// unpackHalf2x16: low and high half of a word as f32.
DEV float half_lo(u32 v) {
  float f;
  asm("{.reg .b16 l, h; mov.b32 {l, h}, %1; cvt.f32.f16 %0, l;}" : "=f"(f) : "r"(v));
  return f;
}
DEV float half_hi(u32 v) {
  float f;
  asm("{.reg .b16 l, h; mov.b32 {l, h}, %1; cvt.f32.f16 %0, h;}" : "=f"(f) : "r"(v));
  return f;
}

// byte_at() from the Q4_K shaders.
DEV u32 byte_at(const u32* w, u32 base_word, u32 b) {
  return (w[base_word + (b >> 2)] >> ((b & 3u) * 8u)) & 0xffu;
}
