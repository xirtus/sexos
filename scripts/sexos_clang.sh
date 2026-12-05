# SPDX-License-Identifier: GPL-3.0-only
# Sourced by scripts/build_libcxx.sh and scripts/build_sysroot.sh: picks the ONE clang
# that builds libc++ and that the sysroot's compilers then run, so headers and compiler
# always match (libc++ 20's headers refuse clang 18).
#
#   SEXOS_CLANG / SEXOS_CLANGXX   override (a name on PATH or a full path)
#
# Default: the newest of clang-21, clang-20, clang-19 on PATH, then Homebrew's llvm
# (macOS: brew install llvm), else plain clang.
# Sets SEXOS_CLANG, SEXOS_CLANGXX (full paths) and SEXOS_CLANG_VERSION (major), and
# stops if the major version is below SEXOS_CLANG_MIN (default 19).
if [[ -z ${SEXOS_CLANG:-} ]]; then
  for v in 21 20 19 ""; do
    if command -v "clang${v:+-$v}" >/dev/null 2>&1; then
      SEXOS_CLANG=clang${v:+-$v}
      break
    fi
  done
  if [[ $SEXOS_CLANG == clang ]]; then
    for d in /opt/homebrew/opt/llvm/bin /usr/local/opt/llvm/bin /opt/homebrew/opt/llvm@20/bin /usr/local/opt/llvm@20/bin; do
      [[ -x $d/clang ]] && SEXOS_CLANG=$d/clang && break
    done
  fi
fi
[[ -n ${SEXOS_CLANG:-} ]] || { echo "no clang found; install clang-20 (apt install clang-20 lld-20 llvm-20)" >&2; exit 1; }
if [[ -z ${SEXOS_CLANGXX:-} ]]; then
  SEXOS_CLANGXX=${SEXOS_CLANG/clang/clang++}
fi
SEXOS_CLANG=$(command -v "$SEXOS_CLANG")
SEXOS_CLANGXX=$(command -v "$SEXOS_CLANGXX")
SEXOS_CLANG_VERSION=$("$SEXOS_CLANG" -dumpversion)
SEXOS_CLANG_VERSION=${SEXOS_CLANG_VERSION%%.*}
if (( SEXOS_CLANG_VERSION < ${SEXOS_CLANG_MIN:-19} )); then
  echo "SexOS C/C++ toolchain needs clang ${SEXOS_CLANG_MIN:-19}+ (libc++ 20); $SEXOS_CLANG is $SEXOS_CLANG_VERSION." >&2
  echo "Install clang-20 (Linux: apt install clang-20 lld-20 llvm-20; macOS: brew install llvm) or set SEXOS_CLANG." >&2
  exit 1
fi
export SEXOS_CLANG SEXOS_CLANGXX SEXOS_CLANG_VERSION
