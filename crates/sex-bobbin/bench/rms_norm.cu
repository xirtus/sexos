// SPDX-License-Identifier: GPL-3.0-only
// CUDA-C port of crates/sex-satin/tests/zebra/rms_norm.comp (local_size_x = 256,
// one workgroup per vector).
#include "common.h"

G void rms_norm(const float* x, const float* wt, float* y, u32 n, float eps) {
  SHARED static float part[256];
  u32 t = TID_X(), base = CTAID_X() * n;
  float s = 0.0f;
  for (u32 i = t; i < n; i += 256u) { float v = x[base + i]; s += v * v; }
  part[t] = s;
  BARRIER();
  for (u32 k = 128u; k > 0u; k >>= 1) {
    if (t < k) part[t] += part[t + k];
    BARRIER();
  }
  float scale = fast_rsqrt(fast_div(part[0], (float)n) + eps);
  for (u32 i = t; i < n; i += 256u) y[base + i] = x[base + i] * scale * wt[i];
}
