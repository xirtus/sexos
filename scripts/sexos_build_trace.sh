#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

if [[ "${SEXOS_TRACE_ACTIVE:-0}" != "1" ]]; then
  echo "[FAIL] sexos_build_trace.sh is sealed. invoke via scripts/entrypoint_build.sh"
  exit 1
fi

if [[ "$#" -ne 1 ]]; then
  echo "[FAIL] usage: scripts/sexos_build_trace.sh <sexos_build_spec.toml>"
  exit 1
fi
SPEC="$1"
[[ -f "$SPEC" ]] || { echo "[FAIL] missing build spec: $SPEC"; exit 1; }

spec_get() {
  local key="$1"
  rg -n "^${key}\\s*=\\s*\"[^\"]+\"" "$SPEC" | head -n1 | sed -E 's/.*=[[:space:]]*"([^"]+)".*/\1/'
}

TARGET="$(spec_get target)"
[[ -n "$TARGET" ]] || { echo "[FAIL] missing target in spec"; exit 1; }

while IFS= read -r forbidden; do
  if env | rg -n "^${forbidden}=" >/dev/null; then
    echo "[FAIL] forbidden branching env detected: ${forbidden}"
    exit 1
  fi
done < <(sed -n '/^vars = \[/,/^\]/p' "$SPEC" | rg -o '"[^"]+"' | tr -d '"')

while IFS= read -r prefix; do
  if env | rg -n "^${prefix}" >/dev/null; then
    echo "[FAIL] forbidden conditional compilation surface: ${prefix}*"
    exit 1
  fi
done < <(sed -n '/^prefixes = \[/,/^\]/p' "$SPEC" | rg -o '"[^"]+"' | tr -d '"')

allowed_crates_raw="$(sed -n '/^crates = \[/,/^\]/p' "$SPEC" | rg -o '"[^"]+"' | tr -d '"')"
is_allowed_crate() {
  local value="$1"
  grep -Fxq "$value" <<<"$allowed_crates_raw"
}

SEXOS_LINKER_MODE="${SEXOS_LINKER:-rust-lld}"
WILD_LINKER_BIN=""
WILD_GROUPS_NORM=""
case "$SEXOS_LINKER_MODE" in
  rust-lld) ;;
  wild)
    WILD_LINKER_BIN="${SEXOS_WILD_BIN:-$ROOT_DIR/target/wild/bin/ld.wild}"
    [[ -x "$WILD_LINKER_BIN" ]] || {
      echo "[FAIL] SEXOS_LINKER=wild requested, missing executable $WILD_LINKER_BIN (run scripts/install_wild.sh)"
      exit 1
    }
    raw_wild_groups="${SEXOS_WILD_GROUPS:-programs}"
    IFS=',' read -r -a wild_group_items <<<"$raw_wild_groups"
    for g in "${wild_group_items[@]}"; do
      case "$g" in
        programs|std|servers|kernel) WILD_GROUPS_NORM+=",${g}," ;;
        all) WILD_GROUPS_NORM+=",programs,std,servers,kernel," ;;
        "") ;;
        *)
          echo "[FAIL] unsupported SEXOS_WILD_GROUPS entry: $g"
          exit 1
          ;;
      esac
    done
    ;;
  *)
    echo "[FAIL] unsupported SEXOS_LINKER: $SEXOS_LINKER_MODE"
    exit 1
    ;;
esac

stage_linker_flag() {
  local group="$1"
  if [[ "$SEXOS_LINKER_MODE" == "wild" && "$WILD_GROUPS_NORM" == *",${group},"* ]]; then
    printf -- '-C linker=%s ' "$WILD_LINKER_BIN"
  fi
}

# Rust cfg values may contain quotes; parse the TOML string rather than grep it.
stage_rustflags() {
  python3 - "$1" <<'PYFLAGS'
import sys, tomllib
with open(sys.argv[1], 'rb') as source:
    value = tomllib.load(source)['stage'][0].get('rustflags', '')
if not isinstance(value, str) or '\n' in value or '\r' in value:
    raise SystemExit('invalid stage rustflags')
print(value)
PYFLAGS
}

run_stage() {
  local stage="$1"
  local action
  action="$(rg -n "^action\\s*=\\s*\"[^\"]+\"" "$stage" | head -n1 | sed -E 's/.*=[[:space:]]*"([^"]+)".*/\1/')"
  [[ -n "$action" ]] || { echo "[FAIL] stage missing action"; exit 1; }

  case "$action" in
    prep_iso_root)
      rm -rf iso_root 2>/dev/null || true
      rm -rf target/build-consumed-inputs
      mkdir -p iso_root/servers iso_root/apps iso_root/programs iso_root/boot/limine
      ;;
    copy_limine)
      cp limine/limine-bios-cd.bin iso_root/boot/limine/
      cp limine/limine-uefi-cd.bin iso_root/boot/limine/
      cp limine/limine-bios.sys iso_root/boot/limine/
      # Fix Limine 7.13.3's BIOS boot-menu countdown hang (idempotent; CI patches
      # limine/ itself before building the installer tool).
      python3 scripts/patch_limine_bios.py iso_root/boot/limine/limine-bios-cd.bin iso_root/boot/limine/limine-bios.sys
      ;;
    cargo_pkg)
      local pkg src dst extra_rustflags linker_flag
      pkg="$(rg -n '^package\s*=\s*"[^"]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/')"
      src="$(rg -n '^source_artifact\s*=\s*"[^"]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/')"
      dst="$(rg -n '^dest_artifact\s*=\s*"[^"]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/')"
      extra_rustflags="$(stage_rustflags "$stage")"
      linker_flag="$(stage_linker_flag kernel)"
      is_allowed_crate "$pkg" || { echo "[FAIL] package not in whitelist: $pkg"; exit 1; }
      RUSTFLAGS="${linker_flag}-C link-arg=-Tkernel/linker.ld ${extra_rustflags:-}" cargo build --locked \
        -Z build-std=core,compiler_builtins,alloc \
        -Z build-std-features=compiler-builtins-mem \
        --package "$pkg" \
        --target "$TARGET" \
        --release
      cp "$src" "$dst"
      ;;
    cargo_manifest)
      local manifest src dst extra_rustflags effective_target stage_group linker_flag
      manifest="$(rg -n '^manifest\s*=\s*"[^"]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/')"
      src="$(rg -n '^source_artifact\s*=\s*"[^"]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/')"
      dst="$(rg -n '^dest_artifact\s*=\s*"[^"]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/')"
      extra_rustflags="$(stage_rustflags "$stage")"
      # A stage may name its own target (programs use SSE; kernel and servers don't).
      stage_target="$(rg -n '^target\s*=\s*"[^"]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/' || true)"
      # Ordinary programs (x86_64-sex-std.json) build the whole standard library.
      stage_std="$(rg -n '^build_std\s*=\s*"[^"]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/' || true)"
      # A stage may name its own Cargo profile ("lean": big programs, Cargo.toml); release otherwise.
      stage_profile="$(rg -n '^profile\s*=\s*"[a-z-]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/' || true)"
      effective_target="${stage_target:-$TARGET}"
      case "$effective_target" in
        x86_64-sex-app.json) stage_group="programs" ;;
        x86_64-sex-std.json) stage_group="std" ;;
        *) stage_group="servers" ;;
      esac
      linker_flag="$(stage_linker_flag "$stage_group")"
      is_allowed_crate "$manifest" || { echo "[FAIL] manifest not in whitelist: $manifest"; exit 1; }
      python3 scripts/build_input_receipt.py begin "$stage"
      # Their std is the toolchain's with SexOS's std::process added (scripts/sex_std_source.py).
      if [[ $effective_target == x86_64-sex-std.json ]]; then
        export __CARGO_TESTS_ONLY_SRC_ROOT
        __CARGO_TESTS_ONLY_SRC_ROOT="$(python3 scripts/sex_std_source.py)"
      else
        unset __CARGO_TESTS_ONLY_SRC_ROOT
      fi
      # Programs and BOOT services alike: the loaders refuse code holding WRPKRU/XRSTOR
      # bytes at any offset. A displacement that holds them by chance moves when the
      # binary links with its sections in another order: programs read SEX_LAYOUT_SEED
      # in build.rs, services get the same shuffle as link arguments. A big program
      # (Gestalt: 44 MiB of code) averages 2-5 chance hits per layout, so a clean one can
      # take a few hundred tries; each relink takes about 3 s.
      # layout_build SEED: one cargo build at that layout ("" = the default layout).
      layout_build() {
        local shuffle=""
        if [[ -n $1 && $effective_target != x86_64-sex-app.json && $effective_target != x86_64-sex-std.json ]]; then
          shuffle="-C link-arg=--shuffle-sections=.rodata*=$1 -C link-arg=--shuffle-sections=.text*=$1"
        fi
        ${1:+env SEX_LAYOUT_SEED=$1} env RUSTFLAGS="${linker_flag}-C relocation-model=pic -C link-arg=-pie ${extra_rustflags:-}${shuffle:+ $shuffle}" cargo build --locked \
          -Z build-std="${stage_std:-core,compiler_builtins,alloc}" \
          -Z build-std-features=compiler-builtins-mem \
          --manifest-path "$manifest" \
          --target "$effective_target" \
          --profile "${stage_profile:-release}"
      }
      # Saved seed: the clean layout the last search found sits next to the binary (it
      # rides the target cache). Build at that layout first: when the binary comes out
      # byte for byte as it was, nothing it is made of changed and the search from 0
      # would end at the same seed, so it is skipped (no relinks, and for services no
      # rebuild of every crate under other RUSTFLAGS). Anything else searches from 0,
      # so the result never depends on what the cache held.
      local seed=0 seedfile="$src.layout-seed" saved="" before=""
      saved="$(cat "$seedfile" 2>/dev/null || true)"
      if [[ $saved =~ ^[1-9][0-9]*$ && -f $src ]]; then
        before="$(sha256sum "$src" | cut -d' ' -f1)"
        layout_build "$saved"
        if [[ "$(sha256sum "$src" | cut -d' ' -f1)" == "$before" ]] && python3 scripts/key_bytes.py "$src" >/dev/null; then
          echo "[layout] $src: unchanged at saved SEX_LAYOUT_SEED=$saved"
          seed=-1
        fi
      fi
      if [[ $seed -eq 0 ]]; then
        layout_build ""
        while ! python3 scripts/key_bytes.py "$src"; do
          seed=$((seed + 1))
          [[ $seed -le 512 ]] || { echo "[FAIL] $src holds a refused instruction at every layout tried"; exit 1; }
          echo "[layout] $src: linking again with SEX_LAYOUT_SEED=$seed"
          layout_build "$seed"
        done
        echo "$seed" > "$seedfile"
        [[ $seed -eq 0 ]] || echo "[layout] $src: clean at SEX_LAYOUT_SEED=$seed (saved)"
      fi
      cp "$src" "$dst"
      python3 scripts/build_input_receipt.py finish "$stage"
      ;;
    sysroot_program)
      # C/C++ programs: an ordinary CMake project linked by the SexOS sysroot.
      local project program dst
      project="$(rg -n '^project\s*=\s*"[^"]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/')"
      program="$(rg -n '^program\s*=\s*"[^"]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/')"
      dst="$(rg -n '^dest_artifact\s*=\s*"[^"]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/')"
      bash scripts/build_sysroot_program.sh "$project" "$program" "$dst"
      ;;
    copy_file)
      local src dst
      src="$(rg -n '^src\s*=\s*"[^"]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/')"
      dst="$(rg -n '^dst\s*=\s*"[^"]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/')"
      cp "$src" "$dst"
      ;;
    wifi_firmware)
      # Intel Wi-Fi and Bluetooth firmware files as one pack BOOT gives sexnet and
      # Cufflinks. Each fetch (pinned, SHA-256 checked) skips files already present
      # and complete; offline builds pack what they have and a chip without its file
      # says "firmware missing" in the boot log.
      bash scripts/fetch_wifi_firmware.sh target/wifi-firmware \
        || echo "[wifi.firmware] note: fetch incomplete; the pack holds only the files present"
      bash scripts/fetch_bt_firmware.sh target/bt-firmware \
        || echo "[bt.firmware] note: fetch incomplete; the pack holds only the files present"
      python3 scripts/make_wifi_firmware_pack.py --out iso_root/firmware/wifi.pack
      ;;
    nvidia_firmware)
      # NVIDIA's GSP-RM files (pinned, SHA-256 checked) as one pack for sexgpu-nv. An
      # offline build packs nothing; the NVIDIA entry then logs "pack_empty".
      bash scripts/fetch_nvidia_gsp_firmware.sh target/nvidia-firmware \
        || echo "[nvidia.firmware] note: fetch incomplete; the pack is empty"
      python3 scripts/make_nvidia_firmware_pack.py --firmware target/nvidia-firmware --out iso_root/firmware/NVGSP.PAK
      ;;
    splicy_studio)
      # SEXOS_SPLICY_STUDIO names a prebuilt binary; otherwise build it when the submodule is
      # checked out (its own cargo target, target/splicy-studio, rides the target cache).
      local studio="${SEXOS_SPLICY_STUDIO:-}"
      if [[ -z "$studio" && -f apps/splicy-studio/Cargo.toml ]]; then
        CARGO_TARGET_DIR="${SEXOS_SPLICY_STUDIO_TARGET_DIR:-$PWD/target/splicy-studio}" bash scripts/build_splicy_studio.sh
        studio="${SEXOS_SPLICY_STUDIO_TARGET_DIR:-$PWD/target/splicy-studio}/x86_64-sex-std/release/splicy-studio"
      fi
      if [[ -n "$studio" && -f "$studio" ]]; then
        cp "$studio" iso_root/programs/splicy-studio
        echo "[splicy.studio] staged $(stat -c %s iso_root/programs/splicy-studio 2>/dev/null || stat -f %z iso_root/programs/splicy-studio) bytes"
      else
        rm -f iso_root/programs/splicy-studio
        echo "[splicy.studio] note: apps/splicy-studio not checked out; /bin/splicy-studio left out"
      fi
      ;;
    sof_firmware)
      # Intel-signed Sound Open Firmware for Tiger Lake's audio DSP (pinned sof-bin,
      # SHA-256 checked) as one pack BOOT gives Bell beside a cAVS lease. An offline build
      # packs nothing; Bell then reports the DSP firmware absent. Intel's licence goes in
      # the pack beside the images it covers.
      bash scripts/fetch_sof_firmware.sh target/sof-firmware \
        || echo "[sof.firmware] note: fetch incomplete; the pack is empty"
      python3 scripts/make_sof_firmware_pack.py --firmware target/sof-firmware --out iso_root/firmware/sof.pack
      ;;
    font_pack)
      # Every UI face in one SXFP pack, mapped read-only into every program at boot.
      mkdir -p iso_root/firmware
      cargo run -q --release -p sex-font --example make_font_pack -- iso_root/firmware/fonts.pack
      ;;
    boot_image)
      if [[ "${SEXOS_RECORDER:-0}" == "1" ]]; then
        # Never silently use decoder-only libraries for a capture profile.
        local record_prefix="${SEXOS_FFMPEG:-$PWD/target/ffmpeg}"
        [[ -f "$record_prefix/sexos-recording-v1" && "$(cat "$record_prefix/sexos-recording-v1")" == "1" ]] || { echo '[FAIL] recorder requires explicit encoder profile'; exit 1; }
        bash scripts/build_record.sh
        cp "${SEXOS_RECORD_TARGET_DIR:-target/record}/x86_64-sex-app/release/record" iso_root/programs/record
        python3 - <<'PY_RECORD'
from pathlib import Path
p=Path('iso_root/limine.cfg');s=p.read_text();anchor='    MODULE_PATH=boot:///apps/hello'
assert anchor in s and '/programs/record' not in s
p.write_text(s.replace(anchor,anchor+'\n    MODULE_PATH=boot:///programs/record'))
PY_RECORD
        python3 scripts/strip_recording_boot.py --root iso_root --receipt iso_root/recording-stripping.json
      fi
      # The disk image `install` writes, built from this ISO's own files.
      python3 scripts/make_boot_image.py --root iso_root --out iso_root/boot.img
      ;;
    package_iso)
      rm -f sexos-v1.0.0.iso
      xorriso -as mkisofs -R -r -J \
        -b boot/limine/limine-bios-cd.bin -no-emul-boot -boot-load-size 4 -boot-info-table \
        --efi-boot boot/limine/limine-uefi-cd.bin -efi-boot-part --efi-boot-image --protective-msdos-label \
        iso_root -o sexos-v1.0.0.iso
      ;;
    limine_bios_install)
      ./limine/limine bios-install sexos-v1.0.0.iso
      ;;
    *)
      echo "[FAIL] undeclared/unsupported action in spec: $action"
      exit 1
      ;;
  esac
}

# Split and execute each [[stage]] block in order declared.
tmpdir="$(mktemp -d)"
awk -v d="$tmpdir" '
  BEGIN { n=0; f="" }
  /^\[\[stage\]\]/ { n++; f=sprintf("%s/stage_%03d.toml", d, n); print > f; next }
  { if (f != "") print >> f }
' "$SPEC"

stage_count="$(ls -1 "$tmpdir"/stage_*.toml 2>/dev/null | wc -l | tr -d ' ')"
[[ "$stage_count" -gt 0 ]] || { echo "[FAIL] no stages declared in spec"; exit 1; }

echo "[SEXOS TRACE] deterministic sequence start"
# Seconds per stage, so CI can show where an image build spends its time.
STAGE_TIMES="${SEXOS_STAGE_TIMES:-target/build-stage-times.tsv}"
mkdir -p "$(dirname "$STAGE_TIMES")"; : > "$STAGE_TIMES"
for stage in "$tmpdir"/stage_*.toml; do
  sid="$(rg -n '^id\s*=\s*"[^"]+"' "$stage" | sed -E 's/.*"([^"]+)".*/\1/')"
  echo "[TRACE] stage=$sid"
  stage_t0=$SECONDS
  run_stage "$stage"
  printf '%s\t%d\n' "$sid" "$((SECONDS - stage_t0))" >> "$STAGE_TIMES"
done

echo "[SEXOS TRACE] deterministic sequence complete"
