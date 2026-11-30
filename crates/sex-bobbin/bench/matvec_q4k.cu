// SPDX-License-Identifier: GPL-3.0-only
// CUDA-C port of crates/sex-satin/tests/zebra/matvec_q4k.comp (local_size 32x4, one
// warp per output row; subgroupAdd becomes a five-step butterfly shuffle).
#include "common.h"

G void matvec_q4k(const u32* w, const float* x, float* o, u32 cols, u32 rows) {
  u32 row = CTAID_X() * 4u + TID_Y();
  if (row >= rows) return;
  u32 lane = TID_X();
  u32 nb = cols >> 8;
  u32 is = lane >> 2, l0 = (lane & 3u) * 8u;
  u32 j = is >> 1, hi = is & 1u;
  float acc = 0.0f;
  for (u32 b = 0u; b < nb; ++b) {
    u32 base = (row * nb + b) * 36u;
    u32 dmw = w[base];
    float dx = half_lo(dmw), dy = half_hi(dmw);
    u32 sc, mn;
    if (is < 4u) {
      sc = byte_at(w, base, 4u + is) & 63u;
      mn = byte_at(w, base, 8u + is) & 63u;
    } else {
      sc = (byte_at(w, base, 8u + is) & 0xfu) | ((byte_at(w, base, is) >> 6) << 4);
      mn = (byte_at(w, base, 8u + is) >> 4) | ((byte_at(w, base, 4u + is) >> 6) << 4);
    }
    float d = dx * (float)sc, m = dy * (float)mn;
    u32 xb = b * 256u + 64u * j + 32u * hi + l0;
    u32 q0 = w[base + 4u + 8u * j + (l0 >> 2)];
    u32 q1 = w[base + 5u + 8u * j + (l0 >> 2)];
    u32 sh = hi * 4u;
    float s = 0.0f, sx = 0.0f;
    for (u32 k = 0u; k < 4u; ++k) {
      float a = x[xb + k], c = x[xb + 4u + k];
      s += (float)((q0 >> (8u * k + sh)) & 0xfu) * a + (float)((q1 >> (8u * k + sh)) & 0xfu) * c;
      sx += a + c;
    }
    acc += d * s - m * sx;
  }
  // subgroupAdd over 32 lanes.
  for (int off = 16; off > 0; off >>= 1) acc += __nvvm_shfl_sync_bfly_f32(0xffffffffu, acc, off, 0x1f);
  if (lane == 0u) o[row] = acc;
}
