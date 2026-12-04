# x17 v176 crash-survivor baseline diagnostic

The signed bundle is staged at
`/tmp/sexos-handoff-20261130/x17-v176-crash-survivor-baseline`.
v176 pairs a freshly built crash-after-fence GPU service with the
v171-equivalent kernel feature set rebuilt from current integration.
The signed v171 kernel-only comparison and all prior bundles remain
available. The physical x17 remains in Void. Physical validation is
pending.

## Image and source identity

| Field | Value |
| --- | --- |
| Integration source commit | `20dccc4bdba74876a424518fb5a570f6f7adf34d` |
| Signed v176 image SHA-256 | `635b0134f6223ffd526783aaa223ad7f1df993c4d20b81fc15bc2462838796d4` |
| GPU ELF SHA-256 | `607106f6dec4dc5fa7c774906654d24196f1f68006d342965ef1e5e0bb680699` |
| Kernel ELF SHA-256 | `1858c9e94457b80b8e0cb1f1b742429e96ddaeb76b7d79b4d5dd23ffceb7e9cd` |
| Signed v152 parent SHA-256 | `d38d8e132d0bbc7654d41ca2ccc93c73edffc0d635a79c6300b0689874cd37bf` |

The clean worktree was `/tmp/ga104-x17-v176-20dccc4`. The 34,603,008-byte
raw FAT16 image replaces exactly `servers/sexgpu-nv` and `sexos-kernel`
on the same signed v152 parent as v171. The full boot sector and the other
25 files match that parent. FAT extraction reproduced both build outputs.
The x86-64 kernel entry is `0xffffffff80200040`. All four load segments
passed the upper-half and page-permission gates. The GPU service passed the
x86-64 `ET_DYN` gate.

Before signing, the build feature gate compared the package manifest's
transitive closure with the verbose GPU compiler invocation. With default
features disabled, `diagnostic-copy-crash-after-fence` was the sole
explicit GPU feature. Its closure includes `diagnostic-copy-elf-swap`,
`diagnostic-vram-roundtrip`, and `diagnostic-ga104-flush-page`. The last
feature enables the stable preboot WPR2 pair. The survivor kernel used
`diagnostic-gpu-elf-swap` and the same six prerequisites as v171, with
current integration's HDA admission recheck. `source-build.json` records
both exact compiler feature sets and the relevant source hashes.

The extracted GPU ELF contains `[nvidia.wpr2.preboot] boot0=` and
`[nvidia.crash_probe] phase=after_copy passes=2 reset_verified=0 pool=retained`.
The extracted kernel contains the guarded BAR0 receipt, the
`[gpu.recovery.survivor] result=` marker with
`sibling_quiet=1 reset_verified=0 dma_reusable=0`, and the custody-change
failure reason. See `marker-gate.log`.

## Commands

Run from a clean worktree at the source pin above.

```sh
build=/tmp/ga104-x17-v176-build
mkdir -p "$build"
RUSTFLAGS='-C link-arg=-Tkernel/linker.ld -C relocation-model=static' \
  cargo build --locked --release --verbose -p sex-kernel \
  --target x86_64-unknown-none --no-default-features --features diagnostic-gpu-elf-swap \
  >"$build/kernel.log" 2>&1
cp target/x86_64-unknown-none/release/sex-kernel "$build/sexos-kernel.elf"
RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' \
  cargo build --locked --release --verbose -p sexgpu-nv \
  --target x86_64-unknown-none --no-default-features --features diagnostic-copy-crash-after-fence \
  >"$build/gpu-176.log" 2>&1
cp target/x86_64-unknown-none/release/sexgpu-nv "$build/sexgpu-nv-176.elf"
cargo build --release --manifest-path tools/sexos-release/Cargo.toml \
  >"$build/release.log" 2>&1
```

The bundle contains `stage.sh` with the exact overlay, feature audit,
signing, and QEMU commands, and `expected-gpu-features.txt` from the
closure audit. Verify the existing signed bundle without writing to it.

```sh
bundle=/tmp/sexos-handoff-20261130/x17-v176-crash-survivor-baseline
tools/sexos-release/target/release/sexos-release verify keys/release.pub "$bundle"
(cd "$bundle" && shasum -a256 -c SHA256SUMS)
```

## Local verification

The signed v152 parent, v176 candidate, and retained v169–v175 bundles
passed Ed25519 and image verification. Under q35/TCG a temporary copy of
v176 booted through UEFI USB and Limine to the QEMU/Bochs firmware
framebuffer. The bounded 45-second run recorded 4 display
heartbeats, zero panics and `gpu=0` in the device manager manifest, then
exited at the configured timeout, status 124. The v176 signature and all
six recorded SHA-256 entries passed again after QEMU.

The GPU host suites passed 291 tests. The standalone kernel suites for
FLR, survivor readback, and HDA sibling receipts each passed five tests.
Native crash, power, and WPR2 evidence remains pending on GA104.

## Physical receipt gate

Preserve the Void R535 oracle before testing and use the NVIDIA boot
entry in a newly qualified GA104 epoch once hardware testing is
authorized. Preserve signed image identity and full raw serial from
before GSP boot through containment, cold cut, and the guarded wake.

1. Require `[nvidia.wpr2.preboot]` with the actual stable `boot0`,
   `wpr2_lo`, and `wpr2_hi` values before GSP begins. The qualified
   fresh-GSP path requires HI=0 and active VT-d custody. Preserve an
   unavailable or nonzero baseline as a stopped attempt.
2. Require two verified CE2 copy passes with distinct fences and intact
   guards, followed by
   `[nvidia.crash_probe] phase=after_copy passes=2 reset_verified=0 pool=retained`
   and deliberate PD53 task exit `0xfd`. Require the kernel quarantine
   receipt, bus mastering disabled, quiet unleased HDA sibling, and
   intact 64 MiB old VT-d pool with one requester, zero loans, zero stuck
   pages, zero faults, zero page-zero reads, zero overflows, and no
   pending fault.
3. Require kernel power-cut eligibility, ACPI-confirmed physical off with
   both PCI functions absent (`group_gone=1 functions=2`), and a new
   recorded cold generation. Use the gated recovery wake from the
   [v150 procedure](X17_GA104_V150_CRASH_COLD_WAKE_2026_12_03.md).
   Require both functions to return with expected PCI identities.
4. Retain the guarded `[gpu.recovery.bar0]` BOOT0, WPR2 LO/HI, RISC-V CPU
   control and flush readbacks, together with `[gpu.recovery.survivor]`
   carrying the same cold generation, old DID and pool, intact custody,
   faults=0, pending=0, and `sibling_quiet=1 reset_verified=0 dma_reusable=0`.
   A rejected bracket is an unavailable observation and must preserve
   the old quarantine. Compare the pre-GSP and post-wake WPR2 pairs only
   when both are complete in the same signed run.

An armed post-wake WPR2 stops active recovery. A clear pair is still an
observation with reset unproven. The gate leaves old DMA quarantined in
either case and grants no new GPU epoch or DMA reuse.
