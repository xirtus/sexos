// SPDX-License-Identifier: GPL-3.0-only
// CUDA-C port of crates/sex-satin/tests/zebra/dequant_q4k.comp (local_size_x = 256).
#include "common.h"

G void dequant_q4k(const u32* w, float* y, u32 n) {
  u32 e = CTAID_X() * 256u + TID_X();
  if (e >= n) return;
  u32 blk = e >> 8, within = e & 255u;
  u32 j = within >> 6, hi = (within >> 5) & 1u, l = within & 31u;
  u32 base = blk * 36u;
  u32 dmw = w[base];
  float dx = half_lo(dmw), dy = half_hi(dmw);
  u32 is = 2u * j + hi;
  u32 sc, mn;
  if (is < 4u) {
    sc = byte_at(w, base, 4u + is) & 63u;
    mn = byte_at(w, base, 8u + is) & 63u;
  } else {
    sc = (byte_at(w, base, 8u + is) & 0xfu) | ((byte_at(w, base, is) >> 6) << 4);
    mn = (byte_at(w, base, 8u + is) >> 4) | ((byte_at(w, base, 4u + is) >> 6) << 4);
  }
  u32 qb = byte_at(w, base, 16u + 32u * j + l);
  u32 q = hi == 1u ? (qb >> 4) : (qb & 0xfu);
  y[e] = dx * (float)sc * (float)q - dy * (float)mn;
}
