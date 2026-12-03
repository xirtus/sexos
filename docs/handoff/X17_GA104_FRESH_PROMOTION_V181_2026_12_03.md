# x17 v181 fresh golden promotion diagnostic

The signed bundle is staged at
`/tmp/sexos-handoff-20261130/x17-v181-gr-fresh-promotion`.
**Staged for host verification. Full physical promotion remains gated.**
No x17 deployment or physical run was performed for this image.

## Source and signed image

| Field | Value |
| --- | --- |
| Integration source commit | `89c8f5e70a49316e93d0e1b4cbdf4c5b19018829` |
| Signed v181 image SHA-256 | `b37ea2217c255a4a1b14a46c3276276ab64a443356dbdb1f1fcaab8946cf5d` |
| GPU ELF SHA-256 | `61111fe525383d2010af1015cafb859a470760fa5034e7bf4eec6448c606de78` |
| Kernel ELF SHA-256 | `1858c9e94457b80b8e0cb1f1b742429e96ddaeb76b7d79b4d5dd23ffceb7e9cd` |
| Signed v162 parent SHA-256 | `6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778` |

The build used the clean isolated worktree `/tmp/ga104-x17-v181-89c8f5e`.
It explicitly enabled the default-off GPU feature
`diagnostic-gr-golden-fresh-promotion`. Cargo selected its four
transitive features, `diagnostic-boot-vtd-samples`,
`diagnostic-ga104-flush-page`, `diagnostic-gr-golden-fresh-vas`, and
`diagnostic-gr-preflight`. The compiler invocation matched the manifest
closure. The shared kernel feature set is `diagnostic-gpu-elf-swap` plus
its prerequisites, and the output matches v179 byte for byte.
`source-build.json` holds the full compiler feature lists and source hashes.

The 34,603,008-byte raw FAT16 image replaces `servers/sexgpu-nv` and
`sexos-kernel` on signed v162. The other 25 files and full boot sector
match the parent. FAT-extracted ELFs matched both build outputs. The GPU
service passed the x86-64 `ET_DYN` gate, and the kernel entry
`0xffffffff80200040` and its four load segments passed the upper-half
and page-permission gates. The GPU ELF contains the pre-VAS zeroing,
C56F allocation, raw promotion request, correlated promotion, C797
initialization and retained-backing completion markers.

## Reproduce and verify

Run from a clean worktree at the source pin above.

```sh
build=/tmp/ga104-x17-v181-build
mkdir -p "$build"
RUSTFLAGS='-C link-arg=-Tkernel/linker.ld -C relocation-model=static' \
  cargo build --locked --release --verbose -p sex-kernel \
  --target x86_64-unknown-none --no-default-features --features diagnostic-gpu-elf-swap \
  >"$build/kernel.log" 2>&1
cp target/x86_64-unknown-none/release/sex-kernel "$build/sexos-kernel.elf"
RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' \
  cargo build --locked --release --verbose -p sexgpu-nv \
  --target x86_64-unknown-none --no-default-features --features diagnostic-gr-golden-fresh-promotion \
  >"$build/gpu-181.log" 2>&1
cp target/x86_64-unknown-none/release/sexgpu-nv "$build/sexgpu-nv-181.elf"
cargo build --release --manifest-path tools/sexos-release/Cargo.toml \
  >"$build/release.log" 2>&1
```

The bundle's `stage-181.sh` contains the exact overlay, feature and marker
checks, signing, and bounded QEMU commands. The expected feature closure is
recorded alongside it. Verify the staged bundle with these read-only
commands.

```sh
bundle=/tmp/sexos-handoff-20261130/x17-v181-gr-fresh-promotion
tools/sexos-release/target/release/sexos-release verify keys/release.pub "$bundle"
(cd "$bundle" && shasum -a256 -c SHA256SUMS)
```

## Host verification

The signed v162 parent, v179 prerequisite, v180 baseline, and v181
candidate verified with the checked-in release public key. A temporary
copy of v181 booted through UEFI USB and Limine under q35/TCG to the
QEMU/Bochs firmware framebuffer. The 45-second run recorded 4
display heartbeats, `gpu=0` in the device manager manifest and zero
panics. It ended at the configured timeout, status 124. The v181
signature and six SHA-256 entries verified again afterward. The
`sex-gpu-nv` and `sex-satin` host suites passed 296 tests.

## Physical prerequisites and expected receipts

Preserve the Void R535 export before a SexOS hardware run. Use v179 in
its own qualified GA104 epoch to verify the fresh RM tree and VAS, the
complete 208-byte `COPY_SERVER_RESERVED_PDES` request and reply, 132
verified pages before and after, the raw PD1 word, unchanged bytes
outside the slot, and clean GSP/VT-d custody. A zero PD1 slot can pass.
Keep v179 as the independent VAS-only gate.

A separate bounded C56F-allocation-only receipt is required before any
full promotion run. v181 advances directly from a successful C56F
allocation and event/VT-d checks into `PROMOTE_CTX` in the same epoch.
v181 therefore cannot provide an independent hold point to review C56F
before promotion. Preserve that physical dependency when selecting the
next image.

After both prerequisites pass, use a
separate qualified epoch for the full diagnostic and retain raw serial.

1. Require `phase=golden_zero verified=1 pre_vas=1` and the correlated
   fresh tree, VAS and reserved-PDE observations under the v179 criteria.
2. Record `phase=golden_vas admitted=1`, the correlated C56F RM allocation
   status and changed words, and `phase=golden_channel` with
   `allocated=1 submission=none`. The diagnostic issues no explicit
   bind or schedule RPC and does not prove the hardware scheduling state.
3. Retain the 560-byte `PROMOTE_CTX` parameter request
   (control `0x2080012b`) in all 35 distinct 16-byte rows, the correlated
   successful `phase=golden_promoted` receipt, and the C797
   initialization and FREE receipt. Require the same fresh RM identities
   through the promotion.
4. Require clean GSP/VT-d receipts and
   `complete context=promoted c797=initialized backing=retained submission=none`.
   Preserve all backing and RM owners through park. This diagnostic
   completes without publishing GPFIFO work or ringing a doorbell.

Any stop or missing receipt leaves the physical gate pending. The
diagnostic exercises an RM golden context initialization sequence.
Physical graphics execution is outside this gate.
