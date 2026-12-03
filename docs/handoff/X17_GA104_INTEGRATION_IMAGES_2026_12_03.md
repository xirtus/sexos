# x17 GA104 integration diagnostic images

The current fresh compute images and physical prerequisite order are in the
[fresh compute ladder](X17_GA104_FRESH_COMPUTE_LADDER_2026_12_03.md).
The images below are historical.

Three signed diagnostic bundles are staged under `/tmp/sexos-handoff-20261130`.
The physical x17 remains in Void for the R535 oracle. All checks below ran
locally. Physical GA104 evidence is pending for each candidate.

## Image identity

The source pin is `11d5f6999a55315fb8a98f6280c4d4c3c0b2d27d` on
`origin/codex/ga104-compute-graphics-integration`. The build used a clean
isolated worktree at `/tmp/ga104-x17-next-11d5f69`.

| Bundle directory | Supersedes | Signed image SHA-256 | GPU ELF SHA-256 |
| --- | --- | --- | --- |
| `x17-v169-gr-golden-fresh-vas` | v166 | `7ce48f0180df9bee39e0edfa573908356fa0f579b7c42876b232f47060df6fbc` | `a94c29111ccfb8fa28c36b125b265fa8ed9b402f9108e05efeb6c676d02c33a2` |
| `x17-v170-ce2-same-channel` | v167 | `1245099e5f1156f23bd1c75d4ab409fcbb14e60df6bde451b0255189306fa758` | `e0347b017d32faf067c359f442704c5e51be5c5e99e104d73304617e00e39c0c` |
| `x17-v171-crash-survivor-bracket` | v168 | `250ddd8ffbea27d8f0b50646414a2db29d881328b4dfb6a41114b9fadaf64163` | `707c52fa7258af624b2505fafbebfaf45d0c5133068f674d9274568232a5711c` |

Each image is 34,603,008 bytes. The common embedded kernel SHA-256 is
`d7bf97fadf4c7424bc5ff0fd72b70b482cc538ae82fd804c7f19f6e9e913a3d1`.
The signed v152 and v162 parents had the same prior kernel hash,
`a40c67ff66a2d5d7033cadeeb5d379ca51563ac85df0265574b5437845b67ad6`.
v169 and v170 layer the current kernel and separate PIC diagnostic GPU
modules over signed v162. v171 layers the same kernel over signed v152,
retaining the accepted v152 GPU ELF byte for byte for the kernel-only
survivor comparison. v166, v167 and v168 remain signed and retained.

## Build and local verification

Run from a clean checkout of the pinned source commit. The pinned Rust
toolchain supplies the `x86_64-unknown-none` target.

```sh
RUSTFLAGS='-C link-arg=-Tkernel/linker.ld -C relocation-model=static' \
  cargo build --locked --release --verbose -p sex-kernel \
  --target x86_64-unknown-none --no-default-features --features diagnostic-gpu-elf-swap
build=/tmp/ga104-x17-next-build
mkdir -p "$build"
cp target/x86_64-unknown-none/release/sex-kernel "$build/sexos-kernel.elf"

for pair in 169:diagnostic-gr-golden-fresh-vas 170:diagnostic-ce2-same-channel; do
  version=${pair%%:*}
  feature=${pair#*:}
  RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' \
    cargo build --locked --release --verbose -p sexgpu-nv \
    --target x86_64-unknown-none --no-default-features --features "$feature"
  cp target/x86_64-unknown-none/release/sexgpu-nv "$build/sexgpu-nv-$version.elf"
done

cargo build --release --manifest-path tools/sexos-release/Cargo.toml
```

The exact local overlay, signing, and QEMU command sequence is retained in
`stage.sh` in each bundle. These commands verify the bundles
without writing them or contacting x17.

```sh
bundles=/tmp/sexos-handoff-20261130
signer="$(pwd)/tools/sexos-release/target/release/sexos-release"
pub="$(pwd)/keys/release.pub"
for name in x17-v169-gr-golden-fresh-vas x17-v170-ce2-same-channel x17-v171-crash-survivor-bracket; do
  "$signer" verify "$pub" "$bundles/$name"
  (cd "$bundles/$name" && shasum -a256 -c SHA256SUMS)
done
```

Each signed index and corresponding image passed Ed25519 verification before
and after QEMU. Each signed parent and superseded bundle also verified. FAT
extraction matched the kernel and GPU input bytes, and the file inventory
matched the signed parent outside the two recorded overlay paths. For v171,
the GPU payload hash also matched its parent. The full FAT16 boot sector
and image byte count matched each parent. The x86-64 kernel entry is
`0xffffffff80200040` with four upper-half load segments and no mixed page
permissions. Each GPU ELF passed the x86-64 `ET_DYN` gate. The static,
signature, ELF, compiler-feature and marker logs are in each bundle. The CE2
publication row fits within 140 of Spindle's 158 bytes. The `sex-satin` and
`sex-gpu-nv` host suites passed 282 tests. The standalone kernel FLR and
survivor suites passed five tests each.

## QEMU framebuffer fallback

QEMU q35/TCG booted a temporary byte-identical copy of each signed image
over UEFI USB storage with the default boot selection, reached kernel entry
through Limine, and used QEMU/Bochs firmware VGA. Each bounded 45-second run
recorded four display heartbeats, zero panics, and `gpu=0` in the device
manager manifest.
The runs exited at the configured timeout, status 124. See the
`qemu-gate.log`, `qemu-uefi.log`, and `qemu-host.log` in each bundle.

## Physical diagnostic gates

- **v169 fresh golden VAS.** Verify all 132 owned VRAM pages through PRAMIN
  before and after `COPY_SERVER_RESERVED_PDES`; retain the decoded control
  receipt, logged root bytes, raw PD1 slot, and clean VT-d counters. The
  staged v169 image does not export every raw page or the raw RPC. Its
  diagnostic has no channel, promotion request, or doorbell, so a pass proves
  VAS handoff only and cannot explain the earlier promotion status 31.
- **v170 CE2 same channel.** Capture two packets per CE2 channel, distinct
  fences, raw ring entries, `GP_GET=GP_PUT`, guard bytes and clean retirement.
- **v171 survivor bracket.** Capture read-only HDA and old-DMA custody on both
  sides of the post-wake BAR0 observations. Retain the old DMA on every result.

Preserve the raw R535 v8 and same-boot function 103 allocation and function 10
FREE capture outlined in [the earlier handoff](X17_GA104_STAGED_IMAGES_2026_12_03.md).
Once hardware testing is authorized, use a separate qualified epoch for each
SexOS diagnostic and retain full raw serial, the signed image identity and
VT-d counters. QEMU lacks the GA104 paths required by these gates.
