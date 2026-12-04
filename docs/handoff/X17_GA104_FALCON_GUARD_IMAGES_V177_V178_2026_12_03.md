# x17 v177 and v178 Falcon polling guard diagnostics

v179 and v180 supersede v177 and v178 for physical testing. The earlier
signed bundles and their identities below remain available. Use the
[current sequencer guard handoff](X17_GA104_SEQUENCER_GUARD_IMAGES_V179_V180_2026_12_03.md).

The bundles are staged under `/tmp/sexos-handoff-20261130`. v177 supersedes
v175 for fresh-VAS raw-control testing. v178 supersedes v176 for the
crash-survivor baseline. The signed v169–v176 bundles remain available.
The physical x17 remains in Void pending the raw export and physical
validation of both diagnostics.

## Signed identities

Both builds are pinned to
`8e914aea99768bb4d8f9d73301e1a3a415fc31af` in the clean isolated worktree
`/tmp/ga104-x17-v177-v178-8e914ae`. This source rejects an all-ones Falcon
BAR0 status sample within the existing polling budget. Falcon reads the
mailboxes only after a readable halt sample.

| Bundle | Signed image SHA-256 | GPU ELF SHA-256 |
| --- | --- | --- |
| `x17-v177-gr-golden-fresh-vas-raw-control` | `4d0cf20cc67eb036dd848c7e651fc431055d9f3ac803cbd843ce65ce4adf7b22` | `3ca6b8c4841267be67b6e8879fe3f7ce88b679603422a5de17520a2a40393e0b` |
| `x17-v178-crash-survivor-baseline` | `2be54ae7796f1b958bdbded2507ab954133daed10cab745fb37a9e896d326b58` | `f50582091324cc668a9df692bad09cb22575bdfdb1f8190591cdf8daecdf2558` |

The common rebuilt kernel SHA-256 is
`1858c9e94457b80b8e0cb1f1b742429e96ddaeb76b7d79b4d5dd23ffceb7e9cd`,
byte-identical to v176. Both images are 34,603,008 bytes. Each verified
overlay replaces exactly the GPU service and kernel, retaining the
remaining 25 files and the full FAT16 boot sector. Extraction reproduced
both built ELF payloads byte for byte. The kernel entry is
`0xffffffff80200040` with four upper-half load segments that passed
page-permission checks. Both GPU services passed the x86-64 `ET_DYN`
gate.

v177 uses signed v162 parent SHA-256
`6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778`.
v178 uses signed v152 parent SHA-256
`d38d8e132d0bbc7654d41ca2ccc93c73edffc0d635a79c6300b0689874cd37bf`.
These are the respective v175 and v176 parent choices.

## Build and verification

From the clean worktree at the pin above, build the shared kernel once and
retain each GPU ELF before compiling the alternate feature set.

```sh
build=/tmp/ga104-x17-v177-v178-build
mkdir -p "$build"
RUSTFLAGS='-C link-arg=-Tkernel/linker.ld -C relocation-model=static' \
  cargo build --locked --release --verbose -p sex-kernel \
  --target x86_64-unknown-none --no-default-features --features diagnostic-gpu-elf-swap \
  >"$build/kernel.log" 2>&1
cp target/x86_64-unknown-none/release/sex-kernel "$build/sexos-kernel.elf"

for pair in 177:diagnostic-gr-golden-fresh-vas 178:diagnostic-copy-crash-after-fence; do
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

The compiled feature lists matched the transitive closure from the pinned
manifest. v177 enables `diagnostic-gr-golden-fresh-vas` and v178 enables
`diagnostic-copy-crash-after-fence`, each with default features disabled.
Both closures include `diagnostic-ga104-flush-page`. Each
`source-build.json` contains the exact compiler feature lists and hashes
of the Falcon guard and diagnostic sources. The v177 marker gate requires
both raw exchange sides and verified retained backing. The v178 gate
requires the preboot WPR2 baseline, crash after two passes, and kernel
post-wake survivor receipts. Each stage script records the overlay,
feature and marker verification, signature and bounded QEMU commands.

```sh
root=/tmp/sexos-handoff-20261130
for name in x17-v177-gr-golden-fresh-vas-raw-control x17-v178-crash-survivor-baseline; do
  tools/sexos-release/target/release/sexos-release verify keys/release.pub "$root/$name"
  (cd "$root/$name" && shasum -a256 -c SHA256SUMS)
done
```

## Local results

The signed parents and retained v169–v176 bundles verified. Both candidate
images verified before and after a bounded 45-second q35/TCG UEFI boot of
temporary copies. QEMU reached kernel entry through Limine and used the
Bochs firmware framebuffer. v177 emitted 4 display heartbeats
and v178 emitted 4. Both runs reported `gpu=0`, recorded zero
panics, and reached the configured timeout at status 124. All six SHA-256
entries in each candidate bundle passed after QEMU.

The GPU host suites passed 293 tests, including the two Falcon tests
for transient and persistent all-ones samples. The FLR, survivor
readback, and HDA sibling kernel suites passed five tests each.

## Physical gates

Preserve the Void R535 oracle before testing. Use separate qualified GA104
epochs, retain the signed image identity and full raw serial, and capture
VT-d counters.

**v177 fresh VAS.** Require correlated fresh RM tree and VAS allocation.
Verify 132 owned pages through PRAMIN before and after the raw
`COPY_SERVER_RESERVED_PDES` exchange (`0x90f10106`). Collect the 208-byte
request and reply in 13 distinct 16-byte rows per side at offsets
`0x00` through `0xc0`, with both summaries complete and a correlated
status-zero reply. Retain the raw before/after root slices and PD1 word,
verify bytes outside the slot unchanged, and accept zero with
`changed=0` because entry copying and updates to non-root parents are
disabled. Require clean post-control GSP/VT-d receipts and
`complete capture=verified backing=retained submission=none`. This gate
covers VAS handoff and the raw RM control bodies.

**v178 survivor baseline.** Require a stable pre-GSP
`[nvidia.wpr2.preboot]` baseline with actual BOOT0 and WPR2 LO/HI and
HI=0 for the fresh GSP path. Retain both verified CE2 passes with distinct
fences and intact guards, then
`[nvidia.crash_probe] phase=after_copy passes=2 reset_verified=0 pool=retained`
and PD53 exit `0xfd`. Require quarantine with bus master disabled, quiet
unleased HDA, intact 64 MiB old DMA pool, one requester and clean VT-d
custody. Require confirmed power-off of both functions and a new cold
generation. After the gated recovery wake, retain both PCI identities,
the guarded BAR0 BOOT0/WPR2/CPU control/flush snapshot, and the survivor
result with the same cold generation and old DID/pool intact,
`sibling_quiet=1 reset_verified=0 dma_reusable=0`, zero faults and no
pending fault. Compare the WPR2 pairs only within that same signed run.
An unavailable or armed result leaves old DMA quarantined, and a clear
result is an observation with reset still unproven. Follow the
[v150 cold wake procedure](X17_GA104_V150_CRASH_COLD_WAKE_2026_12_03.md).
