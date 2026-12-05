// SPDX-License-Identifier: GPL-3.0-only
#include "source_decoder.h"

using sexos::v8_port::SourceDecoder;

extern "C" int probe_utf8(const uint8_t* input, unsigned length) {
  SourceDecoder decoder;
  constexpr uint32_t expected[] = {'x', 0, 0xe9, 0x20ac, 0x1f642};
  unsigned count = 0;
  uint32_t scalar = 0;
  for (unsigned i = 0; i < length; ++i) {
    const auto result = decoder.Push(input[i], scalar);
    if (result == SourceDecoder::kInvalid) return 1;
    if (result == SourceDecoder::kScalar) {
      if (count == 5 || scalar != expected[count++]) return 2;
    }
  }
  if (!decoder.Complete() || count != 5) return 3;

  constexpr uint8_t malformed[][4] = {
           {0xc0, 0xaf, 0, 0}, {0xed, 0xa0, 0x80, 0},
           {0xf4, 0x90, 0x80, 0x80}, {0x80, 0, 0, 0}};
  for (const auto& bytes : malformed) {
    SourceDecoder invalid;
    for (auto b : bytes) invalid.Push(b, scalar);
    if (invalid.Push('x', scalar) != SourceDecoder::kInvalid) return 4;
  }
  SourceDecoder split;
  if (split.Push(0xc2, scalar) != SourceDecoder::kMore || split.Complete()) return 5;
  if (split.Push(0xa2, scalar) != SourceDecoder::kScalar || scalar != 0xa2) return 6;
  return 0;
}
