# x17 v186 ordinary child PROMOTE_CTX checkpoint

The signed bundle is staged at
`/tmp/sexos-handoff-20261130/x17-v186-compute-fresh-promote`.
v186 repeats fresh golden setup and ordinary child C56F ALLOC, BIND,
and SCHEDULE before performing one child `PROMOTE_CTX` and parking.
Keep v185 as the separate physical SCHEDULE-only prerequisite.
The physical x17 remains in Void.

## Signed identities and build

| Field | Value |
| --- | --- |
| Integration source commit | `a0fd2938ded675cba76c0ebb4fba4221b111e110` |
| Signed v186 image SHA-256 | `b67204fd6a8380b0dedf8bd2471ac11279fc268947f7bcdfd1cd9e872bc54bcf` |
| GPU ELF SHA-256 | `2a6bce77dc46a803d9cebf00073b198cfe8716e97ff3ba8df491f57bfce4df58` |
| Kernel ELF SHA-256 | `1858c9e94457b80b8e0cb1f1b742429e96ddaeb76b7d79b4d5dd23ffceb7e9cd` |
| Signed v162 parent SHA-256 | `6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778` |

The clean worktree was `/tmp/ga104-x17-v186-a0fd293`. The image is
34,603,008 bytes, and replaces exactly the GPU service and kernel
on signed v162. The full boot sector and 25 other FAT16 files match the
parent. FAT extraction reproduced both built payloads byte for byte.
The kernel matches signed v185, with entry `0xffffffff80200040` and
four upper-half load segments that passed the page-permission gate.
The GPU ELF passed the x86-64 `ET_DYN` gate.

The sole explicitly selected GPU feature is the default-off
`diagnostic-compute-gr-fresh-promote`. The compiler feature list matched
the manifest closure, which adds promotion to the v185 SCHEDULE set.
`source-build.json` records both exact feature sets and relevant
source hashes. The extracted GPU ELF passed the prerequisite, exact
echo and terminal marker gates. Allocation-only, BIND-only and
SCHEDULE-only child terminal markers are absent.

```sh
build=/tmp/ga104-x17-v186-build
mkdir -p "$build"
RUSTFLAGS='-C link-arg=-Tkernel/linker.ld -C relocation-model=static' \
  cargo build --locked --release --verbose -p sex-kernel \
  --target x86_64-unknown-none --no-default-features --features diagnostic-gpu-elf-swap \
  >"$build/kernel.log" 2>&1
cp target/x86_64-unknown-none/release/sex-kernel "$build/sexos-kernel.elf"
RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' \
  cargo build --locked --release --verbose -p sexgpu-nv \
  --target x86_64-unknown-none --no-default-features --features diagnostic-compute-gr-fresh-promote \
  >"$build/gpu-186.log" 2>&1
cp target/x86_64-unknown-none/release/sexgpu-nv "$build/sexgpu-nv-186.elf"
cargo build --release --manifest-path tools/sexos-release/Cargo.toml \
  >"$build/release.log" 2>&1
```

The bundle contains `stage-186.sh` with overlay, source, feature, marker,
signature and QEMU verification. Check the existing staged bundle with
these read-only commands.

```sh
bundle=/tmp/sexos-handoff-20261130/x17-v186-compute-fresh-promote
tools/sexos-release/target/release/sexos-release verify keys/release.pub "$bundle"
(cd "$bundle" && shasum -a256 -c SHA256SUMS)
```

## Host verification

The signed v162 parent, the six preceding physical gate images, and v186
verified with the checked-in release key. A temporary copy of v186 booted
through UEFI USB and Limine under q35/TCG to the Bochs firmware framebuffer.
The 45-second run emitted 4 display heartbeats, reported
`gpu=0` in the device manager manifest, and recorded zero panics.
It ended at the configured timeout, status 124. Signature and SHA-256
checks passed again afterward. All 299 GPU host tests passed.
The QEMU result covers the default framebuffer fallback.

## Physical pass gate

Preserve the Void R535 export. Require the physical v179 → v182 → v181 →
v183 → v184 → v185 receipts before v186. Once hardware testing is
authorized, use a fresh GPU epoch, retain signed image identity and
full raw serial, and preserve the RM-event and VT-d evidence.

1. Require the repeated golden and ordinary child C56F/BIND/SCHEDULE
   receipts in v186, including the matching two-byte SCHEDULE echo and
   clean quiet window. Preserve the retained child client
   `0xc1d00003`, subdevice `0x5d1d0000`, VAS `0x90f10000`, channel
   `0xf1f00020`, runlist and CHID 32.
2. Capture `[nvidia.compute.fresh_promote] phase=promotion_attempt`
   for that owner with the raw pre-promotion CHRAM. Require the
   correlated `phase=promotion_reply` on the same client, subdevice and
   channel with `command=0x2080012b status=0 params=560 entries=8 echo=exact correlated=1`.
   The driver validates the echoed frame. The serial receipt summarizes
   this check and carries no raw ordinary-promotion payload. The
   source-backed inactive row ID 11 is outside the eight active entries.
3. Require 250 ms of clean RM events and VT-d evidence through the
   terminal. Preserve raw CHRAM and the same client, VAS, channel,
   runlist and CHID, with `child_promotion=acknowledged c7c0=unallocated
   quiet_ms=250 backing=retained submission=none`.
   [Ordinary promotion wire reference](X17_GA104_R535_CHILD_BIND_ORACLE_2026_12_03.md)

The accepted reply establishes RM acknowledgment. Installed PDB,
hardware scheduling, GPU execution, and retirement remain outside
this gate. The driver retains all backing through park and issues
zero C7C0 allocations or GPFIFO publications.
