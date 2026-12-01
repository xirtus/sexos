// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include "../upstream/src/third_party/utf8-decoder/utf8-decoder.h"

namespace sexos::v8_port {

// Feed source bytes across any number of chunks. An invalid stream stays
// invalid. A caller may consume scalar only after a kScalar result.
class SourceDecoder {
 public:
  enum Result { kMore, kScalar, kInvalid };

  Result Push(uint8_t byte, uint32_t& scalar) {
    Utf8DfaDecoder::Decode(byte, &state_, &buffer_);
    if (state_ == Utf8DfaDecoder::kReject) return kInvalid;
    if (state_ != Utf8DfaDecoder::kAccept) return kMore;
    scalar = buffer_;
    buffer_ = 0;
    return kScalar;
  }

  bool Complete() const { return state_ == Utf8DfaDecoder::kAccept; }

 private:
  Utf8DfaDecoder::State state_ = Utf8DfaDecoder::kAccept;
  uint32_t buffer_ = 0;
};

}  // namespace sexos::v8_port
