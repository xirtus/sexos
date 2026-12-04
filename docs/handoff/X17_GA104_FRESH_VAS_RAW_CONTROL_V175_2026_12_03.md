# x17 v175 fresh golden VAS raw-control diagnostic

The signed bundle is staged at
`/tmp/sexos-handoff-20261130/x17-v175-gr-golden-fresh-vas-raw-control`.
v175 adds the raw `COPY_SERVER_RESERVED_PDES` exchange to the v169 fresh
VAS diagnostic. The earlier signed v169–v174 bundles remain available.
The physical x17 remains in Void. Physical validation is pending.

## Signed image and source identity

| Field | Value |
| --- | --- |
| Integration source commit | `c353e1106651f67c720e1de82f50d74b3430134f` |
| Signed v175 image SHA-256 | `41388fb09597f8bb6f93bc582d45b4d290abed9018d2b4b5a8aa83badd370c2c` |
| GPU ELF SHA-256 | `784fb6ee5adeb6bd1eb6f0f86093ddcdeae5fefd9e2b97c66d11fd5f310e20b4` |
| Kernel ELF SHA-256 | `d7bf97fadf4c7424bc5ff0fd72b70b482cc538ae82fd804c7f19f6e9e913a3d1` |
| Signed v162 parent SHA-256 | `6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778` |

The clean isolated build used `/tmp/ga104-x17-v175-c353e11`. The FAT16
image is 34,603,008 bytes. The overlay replaces `servers/sexgpu-nv` and
`sexos-kernel` on the signed v162 parent. The other 25 files and full boot
sector match the parent. FAT extraction reproduced both ELF build outputs
byte for byte. The rebuilt kernel matches the v169 kernel, with entry
`0xffffffff80200040`. Its four load segments passed the upper-half and
page-permission gates. The GPU service passed the x86-64 `ET_DYN` gate.

The sole explicitly enabled GPU feature is `diagnostic-gr-golden-fresh-vas`.
The exact compiled set also includes `diagnostic-boot-vtd-samples`,
`diagnostic-ga104-flush-page`, and `diagnostic-gr-preflight`. The bundle's
`source-build.json` records both feature lists and relevant source hashes.
The embedded ELF includes request/reply summaries and row markers, the
split root markers, and the retained-backing completion marker.

## Commands

Run from the clean worktree at the pinned source commit.

```sh
build=/tmp/ga104-x17-v175-build
mkdir -p "$build"
RUSTFLAGS='-C link-arg=-Tkernel/linker.ld -C relocation-model=static' \
  cargo build --locked --release --verbose -p sex-kernel \
  --target x86_64-unknown-none --no-default-features --features diagnostic-gpu-elf-swap \
  >"$build/kernel.log" 2>&1
cp target/x86_64-unknown-none/release/sex-kernel "$build/sexos-kernel.elf"
RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' \
  cargo build --locked --release --verbose -p sexgpu-nv \
  --target x86_64-unknown-none --no-default-features --features diagnostic-gr-golden-fresh-vas \
  >"$build/gpu-175.log" 2>&1
cp target/x86_64-unknown-none/release/sexgpu-nv "$build/sexgpu-nv-175.elf"
cargo build --release --manifest-path tools/sexos-release/Cargo.toml \
  >"$build/release.log" 2>&1
```

The bundle contains `stage.sh` with the exact overlay, signing, and
bounded QEMU commands. Verify the staged image without writing it.

```sh
bundle=/tmp/sexos-handoff-20261130/x17-v175-gr-golden-fresh-vas-raw-control
tools/sexos-release/target/release/sexos-release verify keys/release.pub "$bundle"
(cd "$bundle" && shasum -a256 -c SHA256SUMS)
```

## Local verification

Ed25519 verification passed for the signed v162 parent, the signed v175
bundle, and the retained v169–v174 bundles. A temporary copy of v175 booted
via UEFI USB and Limine under q35/TCG to the QEMU/Bochs firmware framebuffer.
The 45-second run emitted 4 display heartbeats, recorded zero
panics, reported `gpu=0` in the device manager manifest, and exited at the
configured timeout, status 124. The Ed25519 signature and six SHA-256
entries verified again after QEMU.

The `sex-gpu-nv` and `sex-satin` host suites passed 291 tests, including
the raw trace's handling of incomplete replies. QEMU verifies the default
fallback path. A complete raw exchange and verified GA104 VAS handoff
require the physical gate below.

## Physical test gate

Preserve the Void R535 oracle, including the same-boot function 103
allocation and function 10 FREE capture. Once physical testing is
authorized, start v175 in a separate qualified GA104 epoch and retain
the full raw serial, signed image identity, and VT-d fault counters.

1. Require the correlated fresh RM tree and VAS allocation receipt and
   `phase=before_control` with 132 owned pages verified through PRAMIN,
   the root identity, and a zero PD1 slot word. Retain the before-root raw
   bytes.
2. Collect the `phase=control_raw` summaries and
   `phase=control_raw_row` records for both sides of
   `COPY_SERVER_RESERVED_PDES` (command `0x90f10106`). Require request
   length 208, reply length 208, and `complete=1` on both summaries.
   Reassemble each side from all 13 distinct 16-byte rows at offsets
   `0x00` through `0xc0`. The bytes are the RM control body, including
   its 24-byte header and 184-byte parameters. If the call times out,
   the request can survive with no reply. A short reply retains available
   rows, and an oversized reply retains the observed length. Neither
   satisfies the complete exchange gate.
3. Require `phase=copy_reserved_pdes status=0 correlated=1`, then
   `phase=after_control` with the 132-page verification, the same root
   and slot identity, the raw PD1 word, unchanged bytes outside that
   slot, and `submission=none`. A zero PD1 word (`changed=0`) is
   compatible with successful R535 backing adoption because this request
   disables entry copying and updates to non-root parent entries.
   Retain the after-root raw bytes and clean post-control GSP/VT-d
   receipts. The passing terminal record is
   `complete capture=verified backing=retained submission=none`.

The raw export covers the control bodies and logged root slices. The
driver verifies every owned page through PRAMIN and exports the verification
counts. The diagnostic stops at VAS handoff with backing retained. It has
no channel, promotion request, or doorbell, so this test cannot resolve
the earlier promotion status 31 or establish graphics execution.
