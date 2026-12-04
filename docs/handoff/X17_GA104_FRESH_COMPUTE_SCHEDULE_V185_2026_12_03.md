# x17 v185 fresh compute child SCHEDULE diagnostic

The signed bundle is staged at
`/tmp/sexos-handoff-20261130/x17-v185-compute-fresh-schedule`.
v185 repeats the fresh golden and ordinary child C56F/BIND stages,
then issues one child SCHEDULE and parks. The x17 was in Void when
this image was staged; no v185 hardware run was performed. Retain v184
as the separate physical BIND-only prerequisite.

## Signed identities and build

| Field | Value |
| --- | --- |
| Integration source commit | `1784cfd557a517a8eed18a43e36a11267711ff80` |
| Signed v185 image SHA-256 | `f832c469a227662d94fede7a564bf00b796f948cecef439a2cda655712ec8f27` |
| GPU ELF SHA-256 | `8ea43e5b100a472b7678d20ce2aa7cc21a0d1ff0e271b56899677123a9abba18` |
| Kernel ELF SHA-256 | `1858c9e94457b80b8e0cb1f1b742429e96ddaeb76b7d79b4d5dd23ffceb7e9cd` |
| Signed v162 parent SHA-256 | `6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778` |

The source was built clean in `/tmp/ga104-x17-v185-1784cfd`. The image is
34,603,008 bytes and overlays the GPU service and kernel on signed v162.
The other 25 files and full FAT16 boot sector match the parent. FAT
extraction matched both build outputs byte for byte. The kernel matches
v184. Its entry is `0xffffffff80200040` and all four load segments passed
the upper-half and page-permission gate. The GPU service passed the
x86-64 `ET_DYN` gate.

The service build explicitly enables only the default-off
`diagnostic-compute-gr-fresh-schedule`. The compiler feature list
matches the manifest closure, which adds SCHEDULE to the v184
BIND feature set. `source-build.json` records both exact compiler
feature sets and the relevant source hashes. The extracted GPU ELF
contains the repeated golden and child qualification markers, the
SCHEDULE attempt and two-byte echo, and the retained terminal marker.
The allocation-only and BIND-only terminal markers are absent.

```sh
build=/tmp/ga104-x17-v185-build
mkdir -p "$build"
RUSTFLAGS='-C link-arg=-Tkernel/linker.ld -C relocation-model=static' \
  cargo build --locked --release --verbose -p sex-kernel \
  --target x86_64-unknown-none --no-default-features --features diagnostic-gpu-elf-swap \
  >"$build/kernel.log" 2>&1
cp target/x86_64-unknown-none/release/sex-kernel "$build/sexos-kernel.elf"
RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' \
  cargo build --locked --release --verbose -p sexgpu-nv \
  --target x86_64-unknown-none --no-default-features --features diagnostic-compute-gr-fresh-schedule \
  >"$build/gpu-185.log" 2>&1
cp target/x86_64-unknown-none/release/sexgpu-nv "$build/sexgpu-nv-185.elf"
cargo build --release --manifest-path tools/sexos-release/Cargo.toml \
  >"$build/release.log" 2>&1
```

The bundle contains `stage-185.sh` with the exact overlay, feature,
marker, signing, and QEMU checks. Verify the staged bundle with these
read-only commands.

```sh
bundle=/tmp/sexos-handoff-20261130/x17-v185-compute-fresh-schedule
tools/sexos-release/target/release/sexos-release verify keys/release.pub "$bundle"
(cd "$bundle" && shasum -a256 -c SHA256SUMS)
```

## Host verification

The signed v162 parent, v179–v184 prerequisite images used by this
diagnostic, and v185 verified with the checked-in release public key.
A temporary copy of v185 booted through UEFI USB and Limine under q35/TCG
to the Bochs firmware framebuffer. The 45-second run emitted 4
display heartbeats, reported `gpu=0` and zero panics, and ended at the
configured timeout, status 124. The v185 signature and SHA-256 manifest
verified again afterward. All 297 host GPU tests passed.

## Physical pass gate

Require the ordered physical v179 → v182 → v181 → v183 → v184 passes
before v185. Preserve the Void R535 export and use a separate qualified
GPU epoch for v185 when x17 is back in SexOS. Retain signed
image identity, full raw serial and VT-d counters.

1. Require the repeated golden initialization and same-epoch child C56F
   allocation and BIND replies, with clean 250 ms quiet windows after
   child allocation and BIND. Preserve the child tree, VAS, runlist,
   CHID 32, child client `0xc1d00003`, handle `0xf1f00020` and engine 1.
2. Capture `[nvidia.compute.fresh_schedule] phase=schedule_attempt` with
   the same child, runlist and CHID plus the raw `chram_before` word.
   Require one correlated `phase=schedule_reply` with
   `command=0xa06f0103 status=0 params=2 echo=0100 correlated=1`.
3. Require the terminal `[nvidia.compute.fresh_schedule] complete` with
   the same owner, engine, runlist and CHID, raw `chram_after`, and
   `schedule_rpc=acknowledged child_promotion=none c7c0=unallocated quiet_ms=250 backing=retained submission=none`.
   Preserve the clean RM/VT-d evidence through park.
   [R535 child wire reference](X17_GA104_R535_CHILD_BIND_ORACLE_2026_12_03.md)

An acknowledged RPC records successful transport and RM correlation.
CHRAM is an observation, and installed PDB, actual scheduling state and
GPU execution remain unverified. Every attempt retains the original
DMA, VRAM, VAS and RM ownership. The checkpoint sends zero child
PROMOTE_CTX or C7C0 ALLOC requests and publishes zero GPFIFO entries.
