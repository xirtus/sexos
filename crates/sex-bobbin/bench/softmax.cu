// SPDX-License-Identifier: GPL-3.0-only
// CUDA-C port of crates/sex-satin/tests/zebra/softmax.comp (local_size_x = 256,
// one workgroup per row, in place).
#include "common.h"

G void softmax(float* s, u32 len, u32 stride) {
  SHARED static float red[256];
  u32 t = TID_X(), base = CTAID_X() * stride;
  float m = -3.402823e38f;
  for (u32 i = t; i < len; i += 256u) m = __nvvm_fmax_f(m, s[base + i]);
  red[t] = m;
  BARRIER();
  for (u32 k = 128u; k > 0u; k >>= 1) {
    if (t < k) red[t] = __nvvm_fmax_f(red[t], red[t + k]);
    BARRIER();
  }
  m = red[0];
  BARRIER();
  float sum = 0.0f;
  for (u32 i = t; i < len; i += 256u) {
    float e = fast_exp(s[base + i] - m);
    s[base + i] = e;
    sum += e;
  }
  red[t] = sum;
  BARRIER();
  for (u32 k = 128u; k > 0u; k >>= 1) {
    if (t < k) red[t] += red[t + k];
    BARRIER();
  }
  float inv = fast_div(1.0f, red[0]);
  for (u32 i = t; i < len; i += 256u) s[base + i] *= inv;
}
