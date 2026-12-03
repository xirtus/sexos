// SPDX-License-Identifier: GPL-3.0-only
// C-ABI helpers requiring x87 80-bit long double return or musl struct layouts.
#include <stdlib.h>
#include <nl_types.h>
#include <ctype.h>
#include <fenv.h>
#include <locale.h>
#include <math.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>
#include <wctype.h>
#include <unistd.h>

extern double strtod(const char *nptr, char **endptr);

long double strtold(const char *nptr, char **endptr) {
  return (long double)strtod(nptr, endptr);
}

// Compiler-rt / libgcc instruction cache flush no-op on coherent x86_64 icache.
void __clear_cache(void *start, void *end) {
  (void)start;
  (void)end;
}

// SexOS currently has no message catalog service. libc++ keeps the classic
// locale API linked, so report an unavailable catalog and preserve defaults.
nl_catd catopen(const char *name, int flag) {
  (void)name;
  (void)flag;
  return (nl_catd)-1;
}

char *catgets(nl_catd catalog, int set, int message, const char *fallback) {
  (void)catalog;
  (void)set;
  (void)message;
  return (char *)fallback;
}

int catclose(nl_catd catalog) {
  (void)catalog;
  return -1;
}

// The sex-libc locale is a single C.UTF-8 locale; _l variants use its existing
// character primitives. These live in this build wrapper until the compiler
// prerequisites are absorbed by the shared sex-libc surface.
#define WIDE_LOCALE_TEST(name, expression) \
  int name##_l(wint_t c, locale_t l) { (void)l; return (expression); }
WIDE_LOCALE_TEST(iswalpha, iswalpha(c))
WIDE_LOCALE_TEST(iswblank, c == ' ' || c == '\t')
WIDE_LOCALE_TEST(iswcntrl, c < 32 || c == 127)
WIDE_LOCALE_TEST(iswdigit, c >= '0' && c <= '9')
WIDE_LOCALE_TEST(iswprint, c >= 32 && c != 127 && c <= 0x10ffff)
WIDE_LOCALE_TEST(iswpunct, iswpunct(c))
WIDE_LOCALE_TEST(iswspace, iswspace(c))
WIDE_LOCALE_TEST(iswupper, iswupper(c))
WIDE_LOCALE_TEST(iswxdigit, (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F'))
#undef WIDE_LOCALE_TEST

int tolower_l(int c, locale_t l) { (void)l; return tolower(c); }
int toupper_l(int c, locale_t l) { (void)l; return toupper(c); }
wint_t towlower_l(wint_t c, locale_t l) { (void)l; return c >= 'A' && c <= 'Z' ? c + 32 : c; }
wint_t towupper_l(wint_t c, locale_t l) { (void)l; return c >= 'a' && c <= 'z' ? c - 32 : c; }
int strcoll_l(const char *a, const char *b, locale_t l) { (void)l; return strcoll(a, b); }
size_t strxfrm_l(char *out, const char *in, size_t n, locale_t l) {
  (void)l;
  size_t len = strlen(in);
  if (n) {
    size_t count = len < n - 1 ? len : n - 1;
    memcpy(out, in, count);
    out[count] = 0;
  }
  return len;
}
int wcscoll_l(const wchar_t *a, const wchar_t *b, locale_t l) { (void)l; return wcscmp(a, b); }
size_t wcsxfrm_l(wchar_t *out, const wchar_t *in, size_t n, locale_t l) {
  (void)l;
  size_t len = wcslen(in);
  if (n) {
    size_t count = len < n - 1 ? len : n - 1;
    for (size_t i = 0; i < count; ++i) out[i] = in[i];
    out[count] = 0;
  }
  return len;
}
wint_t btowc(int c) { return c >= 0 && c <= 127 ? (wint_t)c : WEOF; }
int wctob(wint_t c) { return c <= 127 ? (int)c : EOF; }

double logb(double x) {
  if (x == 0.0) return -INFINITY;
  if (isnan(x) || isinf(x)) return x;
  int exponent;
  frexp(x, &exponent);
  return (double)(exponent - 1);
}

int feclearexcept(int exceptions) {
  unsigned int mxcsr;
  __asm__ volatile("stmxcsr %0" : "=m"(mxcsr));
  mxcsr &= ~(unsigned int)(exceptions & FE_ALL_EXCEPT);
  __asm__ volatile("ldmxcsr %0" : : "m"(mxcsr));
  if ((exceptions & FE_ALL_EXCEPT) == FE_ALL_EXCEPT)
    __asm__ volatile("fnclex");
  return 0;
}
int fetestexcept(int exceptions) {
  unsigned int mxcsr;
  unsigned short status;
  __asm__ volatile("stmxcsr %0" : "=m"(mxcsr));
  __asm__ volatile("fnstsw %0" : "=am"(status));
  return (mxcsr | status) & exceptions & FE_ALL_EXCEPT;
}

int gethostname(char *name, size_t size) {
  static const char host[] = "sexos";
  if (size < sizeof(host)) return -1;
  memcpy(name, host, sizeof(host));
  return 0;
}
pid_t getsid(pid_t pid) { (void)pid; return -1; }
char *strsignal(int signal) { (void)signal; return "unknown signal"; }
