// SPDX-License-Identifier: GPL-3.0-only
// CUDA-C port of crates/sex-satin/tests/zebra/rope.comp (local_size_x = 64).
#include "common.h"

G void rope(float* x, const float* freq, u32 heads, u32 head_dim, u32 rot, u32 pos, u32 mode) {
  u32 g = CTAID_X() * 64u + TID_X();
  u32 half_rot = rot >> 1;
  if (g >= heads * half_rot) return;
  u32 h = g / half_rot, i = g - h * half_rot;
  u32 a = mode == 0u ? 2u * i : i;
  u32 b = mode == 0u ? 2u * i + 1u : i + half_rot;
  float t = (float)pos * freq[i];
  float c = __nvvm_cos_approx_f(t), s = __nvvm_sin_approx_f(t);
  u32 o = h * head_dim;
  float x0 = x[o + a], x1 = x[o + b];
  x[o + a] = x0 * c - x1 * s;
  x[o + b] = x0 * s + x1 * c;
}
