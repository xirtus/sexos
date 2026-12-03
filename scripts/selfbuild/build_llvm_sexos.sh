#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Cross-compiles LLVM 22.1.8 + Clang + llvm-ar + libc++/libc++abi for SexOS
# ordinary programs (x86_64-sex-std.json), matching rust-toolchain.toml's exact
# rust-lang/llvm-project revision (52ed14fcd56afc30f9cccd8ca8ce237c2eef7e04).
#
# Key architectural properties:
# - Zero fork/exec or pipes: CLANG_SPAWN_CC1=OFF + 0001-sexos-inprocess-and-unix.patch
#   run -cc1 and -cc1as (including multi-step .S preprocess + integrated assembler)
#   100% in-process inside a single SexOS program window/folder.
# - No exceptions or RTTI (-fno-exceptions -fno-rtti -fno-cxa-atexit), matching
#   scripts/build_libcxx.sh and keeping static destructors below sex_libc::cxx::MAX_EXIT.
# - Size-optimized (-Oz + --gc-sections + --icf=all + --strip-all, X86 target only)
#   so stripped clang fits well inside SexOS's 64 MiB program store limit.
# - Every object and final ELF is verified clean against scripts/key_bytes.py
#   (no accidental WRPKRU / XRSTOR / XRSTORS byte sequences in executable segments).
#
# Usage:
#   bash scripts/selfbuild/build_llvm_sexos.sh [--tools llvm-ar|clang|all] [--clean-work]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

TOOLS_MODE="all"
CLEAN_WORK=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --tools)
      TOOLS_MODE="${2:?missing value for --tools}"
      shift 2
      ;;
    --tools=*)
      TOOLS_MODE="${1#*=}"
      shift
      ;;
    --clean-work)
      CLEAN_WORK=1
      shift
      ;;
    *)
      echo "usage: $0 [--tools llvm-ar|clang|all] [--clean-work]" >&2
      exit 1
      ;;
  esac
done

WORK_DIR="${SEXOS_LLVM_WORK_DIR:-/tmp/sexos-llvm-work}"
OUT_DIR="${SEXOS_LLVM_OUT_DIR:-/tmp/sexos-llvm-out}"
LLVM_REPO="${LLVM_REPO:-https://github.com/rust-lang/llvm-project.git}"
LLVM_REV="${LLVM_REV:-52ed14fcd56afc30f9cccd8ca8ce237c2eef7e04}"
MUSL_VER="${MUSL_VER:-1.2.5}"
MAX_PROGRAM_BYTES=$((64 * 1024 * 1024))

mkdir -p "$WORK_DIR" "$OUT_DIR/bin" "$OUT_DIR/lib" "$OUT_DIR/include"

find_tool() {
  local name="$1"
  shift
  for candidate in "$@"; do
    if [[ -x "$candidate" ]]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  if command -v "$name" >/dev/null 2>&1; then
    command -v "$name"
    return 0
  fi
  return 1
}

LLVM_BREW="/opt/homebrew/opt/llvm/bin"
CLANG_CC="${CLANG_CC:-$(find_tool clang "$LLVM_BREW/clang")}"
CLANG_CXX="${CLANG_CXX:-$(find_tool clang++ "$LLVM_BREW/clang++")}"
HOST_CC="${HOST_CC:-$(find_tool cc /usr/bin/clang "$CLANG_CC")}"
HOST_CXX="${HOST_CXX:-$(find_tool c++ /usr/bin/clang++ "$CLANG_CXX")}"
LLVM_AR="${LLVM_AR:-$(find_tool llvm-ar "$LLVM_BREW/llvm-ar")}"
LLVM_RANLIB="${LLVM_RANLIB:-$(find_tool llvm-ranlib "$LLVM_BREW/llvm-ranlib")}"
LLVM_NM="${LLVM_NM:-$(find_tool llvm-nm "$LLVM_BREW/llvm-nm")}"
LLVM_STRIP="${LLVM_STRIP:-$(find_tool llvm-strip "$LLVM_BREW/llvm-strip")}"
LLVM_READELF="${LLVM_READELF:-$(find_tool llvm-readelf "$LLVM_BREW/llvm-readelf")}"
NINJA="${NINJA:-$(find_tool ninja /opt/homebrew/bin/ninja)}"

if ! CMAKE="$(find_tool cmake /tmp/sexos-cmake-venv/bin/cmake /opt/homebrew/bin/cmake 2>/dev/null)"; then
  echo "[llvm-sexos] bootstrapping cmake into /tmp/sexos-cmake-venv ..."
  python3 -m venv /tmp/sexos-cmake-venv
  /tmp/sexos-cmake-venv/bin/pip install -q cmake
  CMAKE="/tmp/sexos-cmake-venv/bin/cmake"
fi

export PATH="$(dirname "$LLVM_READELF"):$(dirname "$NINJA"):$(dirname "$CMAKE"):$PATH"

JOBS="$( (sysctl -n hw.ncpu 2>/dev/null || nproc 2>/dev/null || echo 4) )"
echo "[llvm-sexos] clang=$CLANG_CC cmake=$CMAKE ninja=$NINJA jobs=$JOBS"

# ── 1. musl x86_64 C headers ───────────────────────────────────────────────────
if [[ -z "${MUSL_INCLUDE:-}" ]]; then
  for d in "$WORK_DIR/musl-sysroot/include" /usr/lib/musl/include /usr/include/x86_64-linux-musl /usr/local/musl/include; do
    if [[ -f "$d/stdio.h" ]]; then
      MUSL_INCLUDE="$d"
      break
    fi
  done
fi
if [[ -z "${MUSL_INCLUDE:-}" || ! -f "$MUSL_INCLUDE/stdio.h" ]]; then
  echo "[llvm-sexos] installing musl-$MUSL_VER x86_64 headers ..."
  rm -rf "$WORK_DIR/musl" "$WORK_DIR/musl-sysroot"
  mkdir -p "$WORK_DIR/musl"
  curl -fsSL "https://musl.libc.org/releases/musl-${MUSL_VER}.tar.gz" | tar -xz -C "$WORK_DIR/musl" --strip-components=1
  make -C "$WORK_DIR/musl" ARCH=x86_64 prefix="$WORK_DIR/musl-sysroot" install-headers >/dev/null
  MUSL_INCLUDE="$WORK_DIR/musl-sysroot/include"
fi
rm -rf "$OUT_DIR/include-c"
mkdir -p "$OUT_DIR/include-c"
cp -rL "$MUSL_INCLUDE"/. "$OUT_DIR/include-c"/
chmod -R u+w "$OUT_DIR/include-c"
MUSL_INC="$OUT_DIR/include-c"

# ── 2. Sparse checkout of rust-lang/llvm-project @ LLVM_REV + SexOS patches ───
LLVM_SRC="${SEXOS_LLVM_SRC_DIR:-$WORK_DIR/llvm-project}"
if [[ ! -d "$LLVM_SRC/llvm" || ! -d "$LLVM_SRC/clang" || ! -d "$LLVM_SRC/runtimes" ]]; then
  echo "[llvm-sexos] sparse-cloning $LLVM_REPO @ $LLVM_REV ..."
  rm -rf "$LLVM_SRC"
  mkdir -p "$LLVM_SRC"
  git -C "$LLVM_SRC" init -q
  git -C "$LLVM_SRC" remote add origin "$LLVM_REPO"
  git -C "$LLVM_SRC" sparse-checkout init --cone
  git -C "$LLVM_SRC" sparse-checkout set llvm clang cmake third-party runtimes libcxx libcxxabi libunwind libc
  git -C "$LLVM_SRC" fetch --depth=1 --filter=blob:none origin "$LLVM_REV"
  git -C "$LLVM_SRC" checkout -q FETCH_HEAD
fi
ACTUAL_LLVM_REV="$(git -C "$LLVM_SRC" rev-parse HEAD)"
if [[ "$ACTUAL_LLVM_REV" != "$LLVM_REV" ]]; then
  echo "[llvm-sexos] source revision mismatch: expected $LLVM_REV, found $ACTUAL_LLVM_REV" >&2
  echo "[llvm-sexos] use a fresh SEXOS_LLVM_WORK_DIR for this revision" >&2
  exit 1
fi

for patch in "$ROOT"/patches/llvm-sexos/*.patch; do
  [[ -f "$patch" ]] || continue
  if git -C "$LLVM_SRC" apply --reverse --check "$patch" >/dev/null 2>&1; then
    echo "[llvm-sexos] patch already applied: $(basename "$patch")"
  else
    echo "[llvm-sexos] applying patch: $(basename "$patch")"
    git -C "$LLVM_SRC" apply "$patch"
  fi
done

# ── 3. Native host TableGen (llvm-min-tblgen, llvm-tblgen, clang-tblgen) ───────
HOST_TBLGEN_DIR="$WORK_DIR/build-host-tblgen"
if [[ ! -x "$HOST_TBLGEN_DIR/bin/llvm-tblgen" || ! -x "$HOST_TBLGEN_DIR/bin/clang-tblgen" ]]; then
  echo "[llvm-sexos] building host TableGen tools ..."
  "$CMAKE" -G Ninja -S "$LLVM_SRC/llvm" -B "$HOST_TBLGEN_DIR" \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_C_COMPILER="$HOST_CC" \
    -DCMAKE_CXX_COMPILER="$HOST_CXX" \
    -DLLVM_TARGETS_TO_BUILD="X86" \
    -DLLVM_ENABLE_PROJECTS="clang" \
    -DLLVM_ENABLE_ZLIB=OFF \
    -DLLVM_ENABLE_ZSTD=OFF \
    -DLLVM_ENABLE_LIBXML2=OFF \
    -DLLVM_ENABLE_TERMINFO=OFF \
    -DLLVM_INCLUDE_TESTS=OFF \
    -DLLVM_INCLUDE_BENCHMARKS=OFF \
    -DLLVM_INCLUDE_EXAMPLES=OFF >/dev/null
  "$NINJA" -C "$HOST_TBLGEN_DIR" -j"$JOBS" llvm-min-tblgen llvm-tblgen clang-tblgen
fi

# Helper: scan all .o files in a CMake build dir for PKU/XSAVE refused key bytes
# and recompile any hit with perturbed flags so archives stay 100% loader-clean.
sanitize_objects() {
  local build_dir="$1"
  python3 - "$build_dir" "$ROOT/scripts/key_bytes.py" <<'PYSAN'
import json, os, shlex, subprocess, sys
from pathlib import Path

build_dir = Path(sys.argv[1]).resolve()
key_bytes_py = Path(sys.argv[2]).resolve()

def refused(b1, b2):
    reg, memory = (b2 >> 3) & 7, (b2 >> 6) != 3
    return (b1 == 0x01 and b2 == 0xEF) or (b1 == 0xAE and reg == 5 and memory) or (b1 == 0xC7 and reg == 3 and memory)

def obj_has_hit(path: Path) -> bool:
    data = path.read_bytes()
    if len(data) < 64 or data[:4] != b"\x7fELF" or data[4] != 2:
        return False
    e_shoff = int.from_bytes(data[40:48], "little")
    e_shentsize = int.from_bytes(data[58:60], "little")
    e_shnum = int.from_bytes(data[60:62], "little")
    if e_shoff == 0 or e_shnum == 0:
        return False
    for idx in range(e_shnum):
        off = e_shoff + idx * e_shentsize
        if off + 40 > len(data):
            break
        sh_type = int.from_bytes(data[off + 4:off + 8], "little")
        sh_flags = int.from_bytes(data[off + 8:off + 16], "little")
        if sh_type == 1 and (sh_flags & 0x4):  # SHT_PROGBITS & SHF_EXECINSTR
            sec_off = int.from_bytes(data[off + 24:off + 32], "little")
            sec_sz = int.from_bytes(data[off + 32:off + 40], "little")
            chunk = data[sec_off:sec_off + sec_sz]
            for i in range(len(chunk) - 2):
                if chunk[i] == 0x0F and refused(chunk[i + 1], chunk[i + 2]):
                    return True
    return False

objs = sorted(build_dir.rglob("*.o"))
bad = [o for o in objs if obj_has_hit(o)]
if not bad:
    print(f"[key-bytes] {build_dir.name}: {len(objs)} objects clean")
    sys.exit(0)

cc_db_path = build_dir / "compile_commands.json"
db = {}
if cc_db_path.exists():
    for entry in json.loads(cc_db_path.read_text()):
        out_p = Path(entry["directory"]) / entry.get("output", "")
        db[out_p.resolve()] = entry

rebuilt = 0
for obj in bad:
    entry = db.get(obj.resolve())
    if not entry:
        raise SystemExit(f"[key-bytes] hit in {obj}, but not found in compile_commands.json")
    base_cmd = entry.get("command") or shlex.join(entry["arguments"])
    fixed = False
    for extra in (
        "-fno-omit-frame-pointer",
        "-O2 -fno-omit-frame-pointer",
        "-O1 -fno-omit-frame-pointer",
        "-Os -fno-inline -fno-omit-frame-pointer",
        "-O1 -fno-inline",
    ):
        subprocess.run(f"{base_cmd} {extra}", shell=True, cwd=entry["directory"], check=True)
        res = subprocess.run([sys.executable, str(key_bytes_py), str(obj)], capture_output=True, text=True)
        if res.returncode == 0:
            print(f"[key-bytes] {obj.relative_to(build_dir)}: cleaned with {extra}")
            fixed = True
            rebuilt += 1
            break
    if not fixed:
        raise SystemExit(f"[key-bytes] unable to eliminate refused bytes in {obj}")

print(f"[key-bytes] {build_dir.name}: cleaned {rebuilt}/{len(objs)} objects")
sys.exit(2 if rebuilt > 0 else 0)
PYSAN
}

RES_INC="$("$CLANG_CC" -print-resource-dir)/include"
COMMON_TARGET_FLAGS="--target=x86_64-unknown-none-elf -nostdinc -isystem $RES_INC -isystem $MUSL_INC \
 -fPIC -msse2 -mno-avx -mno-red-zone -fno-stack-protector -ftls-model=local-exec \
 -ffunction-sections -fdata-sections -D_GNU_SOURCE -D__unix__=1 -D__sexos__=1"

# ── 4. SexOS libc++.a & libc++abi.a (LLVM 22.1.8) ──────────────────────────────
LIBCXX_OUT="$OUT_DIR/libcxx"
LIBCXX_BUILD="$WORK_DIR/build-libcxx"
if [[ ! -f "$LIBCXX_OUT/lib/libc++.a" || ! -f "$LIBCXX_OUT/lib/libc++abi.a" ]]; then
  echo "[llvm-sexos] building libc++.a and libc++abi.a for SexOS ..."
  if [[ ! -f "$LIBCXX_BUILD/build.ninja" ]]; then
    LIBCXX_C_FLAGS="$COMMON_TARGET_FLAGS -Oz"
    LIBCXX_CXX_FLAGS="$COMMON_TARGET_FLAGS -fno-exceptions -fno-c++-static-destructors -fno-use-cxa-atexit -Oz"
    "$CMAKE" -G Ninja -S "$LLVM_SRC/runtimes" -B "$LIBCXX_BUILD" \
      -DLLVM_ENABLE_RUNTIMES="libcxx;libcxxabi" \
      -DCMAKE_BUILD_TYPE=MinSizeRel \
      -DCMAKE_EXPORT_COMPILE_COMMANDS=ON \
      -DCMAKE_C_COMPILER="$CLANG_CC" \
      -DCMAKE_CXX_COMPILER="$CLANG_CXX" \
      -DCMAKE_AR="$LLVM_AR" \
      -DCMAKE_RANLIB="$LLVM_RANLIB" \
      -DCMAKE_SYSTEM_NAME=Linux \
      -DCMAKE_SYSTEM_PROCESSOR=x86_64 \
      -DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY \
      -DCMAKE_C_FLAGS="$LIBCXX_C_FLAGS" \
      -DCMAKE_CXX_FLAGS="$LIBCXX_CXX_FLAGS" \
      -DCMAKE_INSTALL_PREFIX="$LIBCXX_OUT" \
      -DLIBCXX_ENABLE_SHARED=OFF \
      -DLIBCXXABI_ENABLE_SHARED=OFF \
      -DLIBCXX_HAS_MUSL_LIBC=ON \
      -DLIBCXX_ENABLE_EXCEPTIONS=OFF \
      -DLIBCXXABI_ENABLE_EXCEPTIONS=OFF \
      -DLIBCXX_ENABLE_FILESYSTEM=ON \
      -DLIBCXX_ENABLE_RANDOM_DEVICE=ON \
      -DLIBCXX_ENABLE_TIME_ZONE_DATABASE=OFF \
      -DLIBCXX_HAS_PTHREAD_API=ON \
      -DLIBCXXABI_HAS_PTHREAD_API=ON \
      -DLIBCXX_INCLUDE_TESTS=OFF \
      -DLIBCXX_INCLUDE_BENCHMARKS=OFF \
      -DLIBCXXABI_INCLUDE_TESTS=OFF \
      -DLIBCXXABI_USE_LLVM_UNWINDER=OFF \
      -DLIBCXX_CXX_ABI=libcxxabi \
      -DLIBCXX_ENABLE_STATIC_ABI_LIBRARY=ON >/dev/null
  fi
  "$NINJA" -C "$LIBCXX_BUILD" -j"$JOBS" install-cxx install-cxxabi
  rc=0
  sanitize_objects "$LIBCXX_BUILD" || rc=$?
  if [[ $rc -eq 2 ]]; then
    rm -f "$LIBCXX_BUILD"/lib/libc++.a "$LIBCXX_BUILD"/lib/libc++abi.a
    "$NINJA" -C "$LIBCXX_BUILD" -j"$JOBS" install-cxx install-cxxabi
  elif [[ $rc -ne 0 ]]; then
    exit "$rc"
  fi
fi

# ── 5. Configure & build LLVM 22.1.8 + Clang static libraries for SexOS ────────
LLVM_BUILD="$WORK_DIR/build-llvm-sexos"
LLVM_C_FLAGS="$COMMON_TARGET_FLAGS -Oz -DNDEBUG"
LLVM_CXX_FLAGS="-nostdinc++ -isystem $LIBCXX_OUT/include/c++/v1 $COMMON_TARGET_FLAGS -fno-exceptions -fno-rtti -fno-c++-static-destructors -fno-use-cxa-atexit -fvisibility-inlines-hidden -Oz -DNDEBUG"

if [[ ! -f "$LLVM_BUILD/build.ninja" ]]; then
  echo "[llvm-sexos] configuring LLVM 22.1.8 + Clang (X86, CLANG_SPAWN_CC1=OFF, -Oz) ..."
  "$CMAKE" -G Ninja -S "$LLVM_SRC/llvm" -B "$LLVM_BUILD" \
    -DCMAKE_SYSTEM_NAME=Linux \
    -DCMAKE_SYSTEM_PROCESSOR=x86_64 \
    -DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY \
    -DCMAKE_BUILD_TYPE=MinSizeRel \
    -DCMAKE_EXPORT_COMPILE_COMMANDS=ON \
    -DCMAKE_C_COMPILER="$CLANG_CC" \
    -DCMAKE_CXX_COMPILER="$CLANG_CXX" \
    -DCMAKE_ASM_COMPILER="$CLANG_CC" \
    -DCMAKE_AR="$LLVM_AR" \
    -DCMAKE_RANLIB="$LLVM_RANLIB" \
    -DCMAKE_NM="$LLVM_NM" \
    -DCMAKE_STRIP="$LLVM_STRIP" \
    -DCMAKE_C_FLAGS="$LLVM_C_FLAGS" \
    -DCMAKE_CXX_FLAGS="$LLVM_CXX_FLAGS" \
    -DCMAKE_ASM_FLAGS="$LLVM_C_FLAGS" \
    -DCMAKE_INSTALL_PREFIX="$OUT_DIR" \
    -DLLVM_NATIVE_TOOL_DIR="$HOST_TBLGEN_DIR/bin" \
    -DLLVM_TABLEGEN="$HOST_TBLGEN_DIR/bin/llvm-tblgen" \
    -DLLVM_HEADERS_TABLEGEN="$HOST_TBLGEN_DIR/bin/llvm-min-tblgen" \
    -DCLANG_TABLEGEN="$HOST_TBLGEN_DIR/bin/clang-tblgen" \
    -DLLVM_TARGETS_TO_BUILD="X86" \
    -DLLVM_DEFAULT_TARGET_TRIPLE="x86_64-unknown-none-elf" \
    -DLLVM_HOST_TRIPLE="x86_64-unknown-linux-musl" \
    -DLLVM_ENABLE_PROJECTS="clang" \
    -DLLVM_ENABLE_EH=OFF \
    -DLLVM_ENABLE_UNWIND_TABLES=OFF \
    -DLLVM_ENABLE_RTTI=OFF \
    -DLLVM_ENABLE_PIC=ON \
    -DLLVM_ENABLE_THREADS=ON \
    -DLLVM_ENABLE_ZLIB=OFF \
    -DLLVM_ENABLE_ZSTD=OFF \
    -DLLVM_ENABLE_LIBXML2=OFF \
    -DLLVM_ENABLE_LIBEDIT=OFF \
    -DLLVM_ENABLE_TERMINFO=OFF \
    -DLLVM_ENABLE_BACKTRACES=OFF \
    -DLLVM_ENABLE_CRASH_OVERRIDES=ON \
    -DLLVM_ENABLE_PLUGINS=OFF \
    -DLLVM_EXPORT_SYMBOLS_FOR_PLUGINS=OFF \
    -DLLVM_INCLUDE_BENCHMARKS=OFF \
    -DLLVM_INCLUDE_TESTS=OFF \
    -DLLVM_INCLUDE_EXAMPLES=OFF \
    -DLLVM_INCLUDE_DOCS=OFF \
    -DCLANG_SPAWN_CC1=OFF \
    -DCLANG_ENABLE_STATIC_ANALYZER=OFF \
    -DCLANG_ENABLE_OBJC_REWRITER=OFF \
    -DCLANG_ENABLE_LIBXML2=OFF \
    -DCLANG_PLUGIN_SUPPORT=OFF \
    -DCLANG_INCLUDE_TESTS=OFF \
    -DCLANG_INCLUDE_DOCS=OFF \
    -DHAVE_DLOPEN=0 \
    -DHAVE_BACKTRACE=0 \
    -DHAVE_MALLINFO=0 \
    -DHAVE_MALLINFO2=0 \
    -DHAVE_SBRK=0 \
    -DHAVE_GETAUXVAL=0 \
    -DHAVE_FCHDIR=0 \
    -DHAVE_POSIX_SPAWN=1 \
    -DHAVE_PTHREAD_GETNAME_NP=0 \
    -DHAVE_PTHREAD_SETNAME_NP=1 >/dev/null
fi

extract_ninja_link_inputs() {
  local tool="$1"
  local rsp_out="$2"
  python3 - "$LLVM_BUILD" "$NINJA" "bin/$tool" "$rsp_out" <<'PYRSP'
import subprocess, sys
from pathlib import Path

build_dir = Path(sys.argv[1]).resolve()
ninja = sys.argv[2]
target = sys.argv[3]
rsp_out = Path(sys.argv[4])

for _ in range(4):
    out = subprocess.run([ninja, "-C", str(build_dir), "-t", "query", target], capture_output=True, text=True, check=True).stdout
    if "input: CMAKE_SYMLINK_EXECUTABLE" not in out:
        break
    aliases = [line.strip() for line in out.splitlines() if line.strip().startswith("bin/") and not line.strip().endswith(":")]
    if not aliases:
        raise SystemExit(f"cannot resolve Ninja executable symlink for {target}")
    target = aliases[0]
else:
    raise SystemExit(f"Ninja executable alias loop for {target}")
rel_inputs = []
seen = set()
in_inputs = False
for raw in out.splitlines():
    line = raw.strip()
    if line.startswith("input:"):
        in_inputs = True
        continue
    if line.startswith("outputs:"):
        break
    if not in_inputs:
        continue
    if line.startswith("||"):
        continue
    tok = line.lstrip("|").strip()
    if tok.endswith("-driver.cpp.o"):
        continue
    if tok.endswith(".o") or (tok.startswith("lib/") and tok.endswith(".a")):
        if tok not in seen:
            seen.add(tok)
            rel_inputs.append(tok)

if not rel_inputs:
    raise SystemExit(f"failed to extract .o/.a link inputs for {target}")

rsp_out.write_text("\n".join(str((build_dir / p).resolve()) for p in rel_inputs) + "\n")
print(" ".join(rel_inputs))
PYRSP
}

build_and_link_sexos_tool() {
  local tool="$1"
  echo "[llvm-sexos] extracting Ninja dependency closure for $tool ..."
  local rsp_file="$LLVM_BUILD/sexos-link-${tool}.rsp"
  local ninja_targets
  ninja_targets="$(extract_ninja_link_inputs "$tool" "$rsp_file")"

  local extra_targets=()
  if [[ "$tool" == "clang" ]]; then
    # Also build clang builtin headers + any remaining LLVM static libs needed by rustc_codegen_llvm
    extra_targets=(
      clang-resource-headers
      lib/libLLVMBitWriter.a
      lib/libLLVMBitReader.a
      lib/libLLVMLinker.a
      lib/libLLVMIRReader.a
      lib/libLLVMAsmPrinter.a
      lib/libLLVMLTO.a
      lib/libLLVMPasses.a
      lib/libLLVMCoverage.a
      lib/libLLVMInstrumentation.a
      lib/libLLVMArchive.a
    )
    # Filter extra_targets to those that exist in build.ninja (e.g. LLVMObject vs LLVMArchive)
    local valid_extra=()
    for t in "${extra_targets[@]}"; do
      if "$NINJA" -C "$LLVM_BUILD" -t query "$t" >/dev/null 2>&1; then
        valid_extra+=("$t")
      fi
    done
    extra_targets=("${valid_extra[@]}")
  fi

  echo "[llvm-sexos] compiling C/C++ objects & archives for $tool ..."
  # shellcheck disable=SC2086
  "$NINJA" -C "$LLVM_BUILD" -j"$JOBS" $ninja_targets "${extra_targets[@]}"

  local rc=0
  sanitize_objects "$LLVM_BUILD" || rc=$?
  if [[ $rc -eq 2 ]]; then
    echo "[llvm-sexos] repacking archives after key-bytes object cleanup ..."
    for a in $ninja_targets "${extra_targets[@]}"; do
      [[ "$a" == *.a ]] && rm -f "$LLVM_BUILD/$a"
    done
    # shellcheck disable=SC2086
    "$NINJA" -C "$LLVM_BUILD" -j"$JOBS" $ninja_targets "${extra_targets[@]}"
  elif [[ $rc -ne 0 ]]; then
    exit "$rc"
  fi

  # Stage static archives & headers into $OUT_DIR for llvm-config-sexos / rustc_codegen_llvm
  cp -f "$LLVM_BUILD"/lib/libLLVM*.a "$OUT_DIR/lib/" 2>/dev/null || true
  cp -f "$LLVM_BUILD"/lib/libclang*.a "$OUT_DIR/lib/" 2>/dev/null || true
  if [[ "$tool" == "clang" ]]; then
    rm -rf "$OUT_DIR/lib/clang"
    cp -r "$LLVM_BUILD/lib/clang" "$OUT_DIR/lib/clang"
    rsync -a --include='*/' --include='*.h' --include='*.inc' --include='*.def' --include='*.td' --exclude='*' \
      "$LLVM_SRC/llvm/include/" "$OUT_DIR/include/"
    rsync -a --include='*/' --include='*.h' --include='*.inc' --include='*.def' --exclude='*' \
      "$LLVM_BUILD/include/" "$OUT_DIR/include/"
  fi

  echo "[llvm-sexos] linking $tool for x86_64-sex-std.json ..."
  local std_src
  std_src="$(python3 "$ROOT/scripts/sex_std_source.py" "$WORK_DIR/sex-std-src")"
  local cargo_target="$WORK_DIR/cargo-target"
  local raw_bin="$cargo_target/x86_64-sex-std/release/$tool"
  local final_bin="$OUT_DIR/bin/$tool"

  local seed=0
  while true; do
    SEX_LAYOUT_SEED="$seed" \
    __CARGO_TESTS_ONLY_SRC_ROOT="$std_src" \
    CARGO_TARGET_DIR="$cargo_target" \
    SEXOS_LLVM_BUILD_DIR="$LLVM_BUILD" \
    SEXOS_LLVM_SRC_DIR="$LLVM_SRC" \
    SEXOS_LIBCXX_DIR="$LIBCXX_OUT" \
    MUSL_INCLUDE="$MUSL_INC" \
    CLANG_CC="$CLANG_CC" \
    CLANG_CXX="$CLANG_CXX" \
    LLVM_AR="$LLVM_AR" \
    RUSTFLAGS="-C relocation-model=pic -C link-arg=-pie" \
    cargo build --locked \
      -Z build-std=std,panic_abort \
      -Z build-std-features=compiler-builtins-mem \
      --manifest-path "$ROOT/scripts/selfbuild/llvm-sexos-host/Cargo.toml" \
      --target "$ROOT/x86_64-sex-std.json" \
      --release --bin "$tool"

    cp -f "$raw_bin" "$final_bin"
    "$LLVM_STRIP" --strip-all "$final_bin"

    if python3 "$ROOT/scripts/key_bytes.py" "$final_bin"; then
      break
    fi
    seed=$((seed + 1))
    if [[ $seed -gt 64 ]]; then
      echo "[llvm-sexos] ERROR: $final_bin still contains refused key bytes after 64 layout seeds" >&2
      exit 1
    fi
    echo "[llvm-sexos] $tool hit refused displacement bytes; relinking with SEX_LAYOUT_SEED=$seed ..."
  done

  local size_bytes
  size_bytes="$(wc -c < "$final_bin" | tr -d ' ')"
  local size_mib
  size_mib="$(python3 -c "print(f'{int($size_bytes)/(1024*1024):.2f}')")"
  echo "[llvm-sexos] OK: $final_bin (${size_bytes} bytes = ${size_mib} MiB, key_bytes=clean, seed=${seed})"
  if [[ "$size_bytes" -gt "$MAX_PROGRAM_BYTES" ]]; then
    echo "[llvm-sexos] ERROR: $tool (${size_bytes} bytes) exceeds 64 MiB SexOS program store limit!" >&2
    exit 1
  fi
}

build_sexos_rust_only_bin() {
  local tool="$1"
  echo "[llvm-sexos] linking helper $tool for x86_64-sex-std.json ..."
  local std_src
  std_src="$(python3 "$ROOT/scripts/sex_std_source.py" "$WORK_DIR/sex-std-src")"
  local cargo_target="$WORK_DIR/cargo-target"
  local raw_bin="$cargo_target/x86_64-sex-std/release/$tool"
  local final_bin="$OUT_DIR/bin/$tool"
  local seed=0
  while true; do
    SEX_LAYOUT_SEED="$seed" \
    __CARGO_TESTS_ONLY_SRC_ROOT="$std_src" \
    CARGO_TARGET_DIR="$cargo_target" \
    RUSTFLAGS="-C relocation-model=pic -C link-arg=-pie" \
    cargo build --locked \
      -Z build-std=std,panic_abort \
      -Z build-std-features=compiler-builtins-mem \
      --manifest-path "$ROOT/scripts/selfbuild/llvm-sexos-host/Cargo.toml" \
      --target "$ROOT/x86_64-sex-std.json" \
      --release --bin "$tool"
    cp -f "$raw_bin" "$final_bin"
    "$LLVM_STRIP" --strip-all "$final_bin"
    if python3 "$ROOT/scripts/key_bytes.py" "$final_bin"; then
      break
    fi
    seed=$((seed + 1))
    [[ $seed -le 64 ]] || { echo "[llvm-sexos] ERROR: $final_bin failed key_bytes" >&2; exit 1; }
  done
  echo "[llvm-sexos] OK: $final_bin ($(wc -c < "$final_bin" | tr -d ' ') bytes, key_bytes=clean)"
}

case "$TOOLS_MODE" in
  llvm-ar)
    build_and_link_sexos_tool "llvm-ar"
    ;;
  clang)
    build_and_link_sexos_tool "clang"
    ;;
  clangprobe)
    build_sexos_rust_only_bin "clangprobe"
    ;;
  all)
    build_and_link_sexos_tool "llvm-ar"
    build_and_link_sexos_tool "clang"
    build_sexos_rust_only_bin "clangprobe"
    ;;
  *)
    echo "unknown --tools mode: $TOOLS_MODE (expected llvm-ar, clang, clangprobe, or all)" >&2
    exit 1
    ;;
esac

if [[ -f "$OUT_DIR/bin/clang" && -f "$OUT_DIR/bin/llvm-ar" && -f "$OUT_DIR/bin/clangprobe" ]]; then
  python3 - "$ROOT" "$OUT_DIR" <<'PYSTORE'
from pathlib import Path
import sys

root, out = map(Path, sys.argv[1:])
sys.path.insert(0, str(root / "scripts"))
from install_program import DIRECTORY_LBA, END_LBA, SECTOR, fits, sectors_for

class SizedFile:
    def __init__(self, path):
        self.size = path.stat().st_size

    def __len__(self):
        return self.size

programs = [(name, SizedFile(out / "bin" / name)) for name in ("clang", "llvm-ar", "clangprobe")]
used = sectors_for(programs) * SECTOR
capacity = (END_LBA - DIRECTORY_LBA) * SECTOR
print(f"[llvm-sexos] program store: {used}/{capacity} bytes ({capacity - used} free)")
if not fits(programs):
    raise SystemExit("[llvm-sexos] clang, llvm-ar, and clangprobe do not fit together in the program store")
PYSTORE
fi

if [[ "$CLEAN_WORK" -eq 1 ]]; then
  echo "[llvm-sexos] cleaning intermediate CMake object directories in $WORK_DIR ..."
  rm -rf "$LLVM_BUILD" "$LIBCXX_BUILD" "$HOST_TBLGEN_DIR"
fi

echo "[llvm-sexos] complete -> $OUT_DIR"
