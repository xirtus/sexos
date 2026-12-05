// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
#include <format>
#include <string>
#if __has_include(<unicode/uchar.h>)
#include <unicode/uchar.h>
#endif
extern "C" int smoke_len(const char *s);
int main() {
  std::string s = std::format("{}", smoke_len("kiss"));
#if __has_include(<unicode/uchar.h>)
  if (!u_isalpha(0x00e4)) return 2;
#endif
  return s == "4" ? 0 : 1;
}
