# x17 v183 and v184 fresh compute child diagnostics

Both signed bundles are staged under `/tmp/sexos-handoff-20261130`.
v183 stops after ordinary child C56F allocation. v184 also performs one
BIND for that child and then parks. Both repeat the fresh golden
initialization sequence in their own boot. The prior images remain
available. The physical x17 remains in Void, and hardware validation is
pending.

## Source and signed identities

Both builds are pinned to
`99b6c7c42dc1f4a96a9443ca060dcb07a2febe29` in the clean worktree
`/tmp/ga104-x17-v183-v184-99b6c7c`. Each 34,603,008-byte image overlays
the GPU service and kernel on signed v162 parent SHA-256
`6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778`.
The full FAT16 boot sector and the other 25 files match the parent.

| Bundle | Signed image SHA-256 | GPU ELF SHA-256 |
| --- | --- | --- |
| `x17-v183-compute-fresh-c56f` | `95c2893cd5d643371ca21745c99d613c3aa8397f690b47e40d3a45bf3199ac53` | `cea97708f8afa93fb492e0dfdc557bc47202e3f1c20e6f9ee602f5197010f4ea` |
| `x17-v184-compute-fresh-bind` | `b0db77aa1b9e7a7559cd4eb2cc9b1e343b5785bd5f1206bb7891cea354d9b320` | `c0808bfbc448f882acc7c2a3d5e6d218f5c29d0f96139e7353dbacc7bf043c30` |

The common kernel SHA-256 is
`1858c9e94457b80b8e0cb1f1b742429e96ddaeb76b7d79b4d5dd23ffceb7e9cd`,
byte-identical to signed v182. FAT extraction reproduced both original
build outputs. The GPU service in each image is x86-64 `ET_DYN`. The
kernel entry is `0xffffffff80200040`, and the four upper-half load
segments passed the page-permission check.

## Build and marker verification

Run from a clean worktree at the source pin. The common kernel is built
once and the GPU binaries are copied out of the target before the next
variant build.

```sh
build=/tmp/ga104-x17-v183-v184-build
mkdir -p "$build"
RUSTFLAGS='-C link-arg=-Tkernel/linker.ld -C relocation-model=static' \
  cargo build --locked --release --verbose -p sex-kernel \
  --target x86_64-unknown-none --no-default-features --features diagnostic-gpu-elf-swap \
  >"$build/kernel.log" 2>&1
cp target/x86_64-unknown-none/release/sex-kernel "$build/sexos-kernel.elf"

for pair in 183:diagnostic-compute-gr-fresh-c56f 184:diagnostic-compute-gr-fresh-bind; do
  version=${pair%%:*}
  feature=${pair#*:}
  RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' \
    cargo build --locked --release --verbose -p sexgpu-nv \
    --target x86_64-unknown-none --no-default-features --features "$feature" \
    >"$build/gpu-$version.log" 2>&1
  cp target/x86_64-unknown-none/release/sexgpu-nv "$build/sexgpu-nv-$version.elf"
done
cargo build --release --manifest-path tools/sexos-release/Cargo.toml \
  >"$build/release.log" 2>&1
```

The sole explicitly selected GPU feature for v183 is
`diagnostic-compute-gr-fresh-c56f`. Its exact transitive dependencies are
`diagnostic-boot-vtd-samples`, `diagnostic-ga104-flush-page`,
`diagnostic-gr-golden-fresh-promotion`, `diagnostic-gr-golden-fresh-vas`,
and `diagnostic-gr-preflight`. v184 explicitly selects
`diagnostic-compute-gr-fresh-bind`, which adds only that feature to the
v183 closure. The expected closures matched the compiler invocation.
Both variants preserve the golden promotion markers. The v183 GPU ELF
has the allocation-only terminal marker and lacks the child BIND reply
and bound terminal markers. The v184 ELF has the child C56F qualification,
BIND reply and bound terminal markers and lacks the allocation-only child
terminal marker.

Each bundle's `source-build.json` records the compiler features and
driver source hashes. Its `stage-183.sh` or `stage-184.sh` records the
overlay, marker and feature gates, signing, and bounded QEMU commands.
Check the signed images with these read-only commands.

```sh
root=/tmp/sexos-handoff-20261130
for name in x17-v183-compute-fresh-c56f x17-v184-compute-fresh-bind; do
  tools/sexos-release/target/release/sexos-release verify keys/release.pub "$root/$name"
  (cd "$root/$name" && shasum -a256 -c SHA256SUMS)
done
```

## Host results

The signed v162 parent, v179/v182/v181 prerequisites and both candidate
images verified. For each candidate, q35/TCG QEMU booted a temporary copy
through UEFI USB and Limine to the Bochs firmware framebuffer. The
45-second runs emitted 4 display heartbeats on v183 and
4 on v184, reported `gpu=0` in the device manager manifest, and
recorded zero panics. Each ended at the configured timeout, status 124.
Both signatures and all six SHA-256 entries per bundle passed again
after QEMU.

The `sex-gpu-nv` and `sex-satin` host suites passed 297 tests, and all 16
prerequisite serial parser tests passed. QEMU exercised the firmware
framebuffer path. Both native child diagnostics still require physical
receipts.

## Physical prerequisites and receipt gates

Preserve the Void R535 export. Once physical testing is authorized, use
separate qualified GPU epochs in this order. Keep original raw serial,
signed image identity and VT-d counters for every stage.

1. **v179 fresh VAS only.** Require complete raw reserved-PDE control,
   verified tables and clean GSP/VT-d state. A zero raw PD1 word can pass.
2. **v182 fresh golden C56F only.** Require the correlated golden C56F
   allocation and retained-backing park receipt. Installed PDB remains
   unverified.
3. **v181 fresh golden promotion.** Require correlated golden promotion,
   identified C797 initialization/FREE, clean GSP/VT-d, and retained
   backing with no submission. These three captures are checked by the
   [GA104 serial receipt tool](X17_GA104_SERIAL_RECEIPT_CHECK_2026_12_03.md).
4. **v183 ordinary child C56F only.** Require the repeated golden pass,
   child MAIN/PATCH zeroing, correlated child RM tree, verified 132-page
   VAS, then the C56F allocation attempt and correlated reply on child
   client `0xc1d00003`, device `0xde1d0000`, VAS `0x90f10000`,
   channel `0xf1f00020` and CHID 32 on the logged runlist. Capture the
   allocation telemetry and clean VT-d/event baseline and quiet checks.
   Require the `[nvidia.compute.fresh_c56f]` terminal with raw CHRAM,
   `c56f=allocated pdb=unverified c7c0=unallocated quiet_ms=250` and
   `backing=retained submission=none`.
5. **v184 ordinary child BIND only.** Require the v183 physical pass
   first. In v184, capture the repeated golden and child stages and the
   `[nvidia.compute.fresh_bind] phase=c56f_qualified` line after the first
   250 ms quiet interval. Require one correlated `phase=bind_reply`
   for the same client and channel with engine 1 and
   `command=0xa06f0104 status=0 params=4 correlated=1`. After the second
   250 ms quiet interval, require the bound terminal with raw CHRAM and
   `c56f=bound schedule_rpc=none child_promotion=none c7c0=unallocated`
   and `backing=retained submission=none`.
   [R535 BIND wire oracle and stop criteria](X17_GA104_R535_CHILD_BIND_ORACLE_2026_12_03.md)

The active paths retain the golden and child owners through park. Neither
variant issues a child SCHEDULE or child promotion request, allocates a
C7C0 child, or publishes GPFIFO work. CHRAM is recorded as an observation.
Installed PDB, hardware scheduling, compute execution, and retirement
remain outside the pass criteria. Any missing or failed receipt stops
progress to the next image.
