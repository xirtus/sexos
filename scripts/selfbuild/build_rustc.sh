#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TARGET=x86_64-sex-std
SOURCE_DATE=2026-07-22
SOURCE_COMMIT=0e29c21d93abc9bdc330182be1fbd33cfd5fee68
SOURCE_SHA256=2a9f2c6ecc9a00ac1abd7f17ba666bf9816f792f74ef77f99da3cc8c2abea45b
SOURCE_URL="https://static.rust-lang.org/dist/$SOURCE_DATE/rustc-nightly-src.tar.xz"
WORK_DIR="${SEXOS_RUSTC_WORK_DIR:-$ROOT_DIR/target/selfbuild/rustc}"
PREPARE_ONLY=0
DRY_RUN=0

usage() {
  echo "Usage: $0 [--prepare-only | --dry-run] [--work-dir DIR]" >&2
}
while (($#)); do
  case "$1" in
    --prepare-only) PREPARE_ONLY=1; shift ;;
    --dry-run) DRY_RUN=1; shift ;;
    --work-dir) [[ $# -ge 2 ]] || { usage; exit 2; }; WORK_DIR="$2"; shift 2 ;;
    *) usage; exit 2 ;;
  esac
done
((PREPARE_ONLY + DRY_RUN <= 1)) || { usage; exit 2; }

command -v python3 >/dev/null || { echo 'python3 is required' >&2; exit 1; }
command -v curl >/dev/null || { echo 'curl is required' >&2; exit 1; }
command -v rustc >/dev/null || { echo 'the pinned rustc is required' >&2; exit 1; }
ACTUAL_COMMIT="$(rustc -vV | sed -n 's/^commit-hash: //p')"
[[ "$ACTUAL_COMMIT" == "$SOURCE_COMMIT" ]] || {
  echo "rustc pin mismatch: expected $SOURCE_COMMIT, found $ACTUAL_COMMIT" >&2
  exit 1
}

mkdir -p "$WORK_DIR"
WORK_DIR="$(cd "$WORK_DIR" && pwd)"
ARCHIVE="$WORK_DIR/rustc-nightly-src.tar.xz"
SOURCE_DIR="$WORK_DIR/rustc-nightly-src"
if [[ ! -f "$ARCHIVE" ]]; then
  curl -fL --retry 3 --output "$ARCHIVE.part" "$SOURCE_URL"
  mv "$ARCHIVE.part" "$ARCHIVE"
fi
python3 - "$ARCHIVE" "$SOURCE_SHA256" <<'PY'
import hashlib, sys
path, expected = sys.argv[1:]
h = hashlib.sha256()
with open(path, 'rb') as source:
    for block in iter(lambda: source.read(1024 * 1024), b''):
        h.update(block)
if h.hexdigest() != expected:
    raise SystemExit(f'{path}: SHA-256 mismatch: {h.hexdigest()} != {expected}')
PY

# The official source archive is the source of truth for this nightly. The matching
# rust-lang/rust GitHub commit is not presently fetchable; never substitute HEAD.
if [[ ! -f "$SOURCE_DIR/.sexos-source-sha256" ]]; then
  rm -rf "$SOURCE_DIR"
  tar -xJf "$ARCHIVE" -C "$WORK_DIR"
  printf '%s\n' "$SOURCE_SHA256" > "$SOURCE_DIR/.sexos-source-sha256"
fi
[[ "$(cat "$SOURCE_DIR/.sexos-source-sha256")" == "$SOURCE_SHA256" ]] || {
  echo "$SOURCE_DIR was prepared with a different source archive" >&2
  exit 1
}

# The pinned source archive vendors Rust's dependencies, but the SexOS shims
# introduce talc and sex-std, which are absent from that vendor snapshot.
# Keep the shim paths outside Rust's workspace and use the registry during this
# host bootstrap. Offline dependency vendoring remains a separate runtime gate.
ln -sfn "$ROOT_DIR" "$WORK_DIR/sexos-repo"
if [[ -f "$SOURCE_DIR/.cargo/config.toml" ]]; then
  mv "$SOURCE_DIR/.cargo/config.toml" "$SOURCE_DIR/.cargo/config.toml.sexos-vendored-backup"
fi

shopt -s nullglob
for patch in "$ROOT_DIR"/patches/rustc-sexos/*.patch; do
  patch_sha="$(python3 - "$patch" <<'PY'
import hashlib, sys
print(hashlib.sha256(open(sys.argv[1], 'rb').read()).hexdigest())
PY
)"
  patch_mark="$SOURCE_DIR/.sexos-applied-$(basename "$patch").sha256"
  if [[ -f "$patch_mark" ]]; then
    [[ "$(cat "$patch_mark")" == "$patch_sha" ]] || {
      echo "$patch changed after application; use a fresh work directory" >&2
      exit 1
    }
    continue
  fi
  if patch -d "$SOURCE_DIR" -p1 --forward --batch --dry-run < "$patch" >/dev/null 2>&1; then
    patch -d "$SOURCE_DIR" -p1 --forward --batch < "$patch"
  elif ! patch -d "$SOURCE_DIR" -p1 --reverse --batch --dry-run < "$patch" >/dev/null 2>&1; then
    echo "Cannot apply or verify $patch against the pinned Rust source" >&2
    exit 1
  fi
  printf '%s\n' "$patch_sha" > "$patch_mark"
done

# Bootstrap needs SexOS's std::process and path implementations in the source it
# compiles. Reuse the existing, pinned overlay; keep B1's fixes in those files.
python3 - "$SOURCE_DIR" "$ROOT_DIR" <<'PY'
from pathlib import Path
import runpy
import sys
source, root = map(Path, sys.argv[1:])
overlay = runpy.run_path(str(root / 'scripts/sex_std_source.py'))
edits = overlay['read_edits'](overlay['EDITS_FILE'].read_bytes())
process = source / 'library/std/src/sys/process/mod.rs'
old = '''    _ => {
        mod unsupported;
        use unsupported as imp;
    }'''
new = '''    target_os = "hermit" => {
        mod sexos;
        use sexos as imp;
    }
'''
text = process.read_text()
if new not in text:
    if text.count(old) != 1:
        raise SystemExit(f'{process}: std process anchor changed')
    process.write_text(text.replace(old, new + old))
(process.parent / 'sexos.rs').write_bytes((root / 'patches/rust-std/process_sexos.rs').read_bytes())
# Older workspaces may already have either of these exports from B3.
prior_paths = (
    '''            pub use super::hermit::{chdir, getcwd, temp_dir};
            pub use super::unsupported::{SplitPaths, split_paths, JoinPathsError, join_paths, current_exe, home_dir};''',
    '''            pub use super::hermit::{chdir, getcwd, temp_dir, SplitPaths, split_paths, JoinPathsError, join_paths};
            pub use super::unsupported::{current_exe, home_dir};''',
)
for name, old, new in edits:
    target = source / 'library' / name
    text = target.read_text()
    if new in text:
        continue
    previous = new.replace('std_edits.json', 'fs_sexos.py')
    if previous != new and previous in text:
        old = previous
    if name == 'std/src/sys/paths/mod.rs':
        old = next((prior for prior in prior_paths if prior in text), old)
    if text.count(old) != 1:
        raise SystemExit(f'{target}: std overlay anchor changed: {old.splitlines()[0]}')
    target.write_text(text.replace(old, new))
(source / 'library/std/src/sys/paths/hermit.rs').write_bytes(overlay['PATHS'].read_bytes())
PY

HOST_TRIPLE="$(rustc -vV | sed -n 's/^host: //p')"
command -v llvm-readelf >/dev/null || { echo 'llvm-readelf is required' >&2; exit 1; }
HOST_RUST_BIN="$(rustc --print sysroot)/lib/rustlib/$HOST_TRIPLE/bin"
# Bootstrap checks target.ar before it downloads CI LLVM. Use tools already
# installed on the build host, including rust-lld from the pinned toolchain.
TARGET_AR="$(command -v llvm-ar || echo "$HOST_RUST_BIN/llvm-ar")"
SEXOS_RUSTC_LLD="$(command -v lld || echo "$HOST_RUST_BIN/rust-lld")"
"$TARGET_AR" --version >/dev/null || { echo "cannot run llvm-ar: $TARGET_AR" >&2; exit 1; }
"$SEXOS_RUSTC_LLD" -flavor gnu --version >/dev/null || {
  echo "cannot run ELF linker: $SEXOS_RUSTC_LLD (install host lld)" >&2; exit 1
}
export SEXOS_RUSTC_LLD
export SEXOS_RUSTC_LINK_PROOF="$WORK_DIR/rustc-link-seed.json"
cp "$ROOT_DIR/x86_64-sex-std.json" "$WORK_DIR/$TARGET.json"
cat > "$SOURCE_DIR/config.toml" <<EOF
change-id = "ignore"

[build]
build = "$HOST_TRIPLE"
host = ["$HOST_TRIPLE", "$TARGET"]
target = ["$HOST_TRIPLE", "$TARGET"]
extended = false

[rust]
channel = "nightly"
download-rustc = false
codegen-backends = ["cranelift"]
lld = false
# The stage2 host sysroot is not installed here, and static Cranelift does not
# use this separate LLVM tool. Avoid rebuilding it with the host stage2 rustc.
llvm-bitcode-linker = false
rpath = false
deny-warnings = false
# Bootstrap treats a custom host linker as a C-compiler wrapper and otherwise
# emits -Wl, compression flags that direct LLD rejects.
compress-debuginfo = "off"

[llvm]
download-ci-llvm = true

[target.$HOST_TRIPLE]
# Bootstrap's native compiler must share compiler globals with its backend
# dylib. It uses the pinned toolchain's LLVM backend to build core/alloc/std.
rustflags = ["-Cprefer-dynamic"]
codegen-backends = ["llvm"]

[target.$TARGET]
crt-static = true
codegen-backends = ["cranelift"]
# Bootstrap otherwise selects macOS cc for this custom host. The wrapper uses
# host LLD and rejects any ELF with forbidden protection-key bytes.
linker = "$ROOT_DIR/scripts/selfbuild/rustc_link.py"
# macOS ar emits empty BSD archives for x86_64 ELF objects. Bootstrap derives
# RANLIB from this AR path, so the same LLVM tool fixes compiler-rt and cc crates.
ar = "$TARGET_AR"
EOF

echo "Pinned Rust source prepared at $SOURCE_DIR"
echo "SexOS target specification at $WORK_DIR/$TARGET.json"
echo "SexOS target tools: ar=$TARGET_AR lld=$SEXOS_RUSTC_LLD"
if ((PREPARE_ONLY)); then exit 0; fi
export RUST_TARGET_PATH="$WORK_DIR"
cd "$SOURCE_DIR"
if ((DRY_RUN)); then
  exec python3 x.py build --dry-run --stage 2 compiler/rustc
fi
python3 x.py build --stage 2 compiler/rustc

# The program store admits one ELF of at most 64 MiB. Strip only after the
# full stage 2 build, then reject dynamic dependencies and forbidden code bytes.
command -v llvm-strip >/dev/null || { echo 'llvm-strip is required' >&2; exit 1; }
RUSTC_ELF="$SOURCE_DIR/build/$HOST_TRIPLE/stage2-rustc/$TARGET/release/rustc-main"
[[ -f "$RUSTC_ELF" ]] || { echo "missing SexOS rustc ELF: $RUSTC_ELF" >&2; exit 1; }
python3 - "$RUSTC_ELF" "$SEXOS_RUSTC_LINK_PROOF" <<'PY'
import hashlib, json, sys
from pathlib import Path
elf, proof = map(Path, sys.argv[1:])
if not proof.is_file():
    raise SystemExit(f'missing safe-layout link proof: {proof}')
record = json.loads(proof.read_text())
digest = hashlib.sha256(elf.read_bytes()).hexdigest()
if digest != record['sha256']:
    raise SystemExit(f'{elf}: hash differs from safe-layout link proof')
print(f'SexOS rustc safe link seed: {record["seed"]}')
PY
llvm-strip --strip-all -o "$WORK_DIR/rustc" "$RUSTC_ELF"
python3 "$ROOT_DIR/scripts/selfbuild/rustc_link.py" --check "$WORK_DIR/rustc"
python3 - "$WORK_DIR/rustc" <<'PY'
from pathlib import Path
import subprocess, sys
p = Path(sys.argv[1])
data = p.read_bytes()
if data[:4] != b'\x7fELF' or int.from_bytes(data[18:20], 'little') != 62:
    raise SystemExit(f'{p}: not an x86_64 ELF')
if len(data) > 64 * 1024 * 1024:
    raise SystemExit(f'{p}: {len(data)} bytes exceeds the 64 MiB program limit')
headers = subprocess.check_output(['llvm-readelf', '-lW', str(p)], text=True)
dynamic = subprocess.check_output(['llvm-readelf', '-dW', str(p)], text=True)
if 'INTERP' in headers or '(NEEDED)' in dynamic:
    raise SystemExit(f'{p}: unexpected dynamic interpreter or dependency')
print(f'SexOS rustc ELF: {p} ({len(data)} bytes), no PT_INTERP or DT_NEEDED')
PY
