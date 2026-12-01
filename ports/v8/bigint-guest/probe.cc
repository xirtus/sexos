// SPDX-License-Identifier: GPL-3.0-only
#include "src/bigint/bigint.h"

extern "C" int probe_bigint() {
  using namespace v8::bigint;
  static_assert(kDigitBits == 64);
  // (2^64 + 3) << 65 carries both input limbs into new positions.
  digit_t value[] = {3, 1};
  digit_t shifted[4] = {};
  LeftShift({shifted, 4}, {value, 2}, 65);
  if (shifted[0] != 0 || shifted[1] != 6 || shifted[2] != 2 || shifted[3] != 0)
    return 1;
  // (2^64 + 3) XOR -2^64 = -(2^65 - 3).
  digit_t negative[] = {0, 1};
  digit_t magnitude[3] = {};
  BitwiseXor_PosNeg({magnitude, 3}, {value, 2}, {negative, 2});
  return magnitude[0] == UINT64_MAX - 2 && magnitude[1] == 1 &&
         magnitude[2] == 0 ? 0 : 2;
}
