# x17 v191 fresh child shader-free C7C0 control

The signed host-only bundle is staged at
`/tmp/sexos-handoff-20261130/x17-v191-compute-fresh-control-no-dispatch`.
**Require a successful physical v189 token receipt before deployment or
a hardware submission claim.** The physical x17 was not accessed.
[Physical prerequisite order](X17_GA104_FRESH_COMPUTE_LADDER_2026_12_03.md)

## Image and build verification

| Field | Value |
| --- | --- |
| Integration source commit | `0ff32888ce50a4277740b248fe0ec125343b2cf6` |
| Signed v191 image SHA-256 | `71647fdc75129713ad468667db6215e1a7c5ea49443e3b3ac5298497dae30d1a` |
| GPU ELF SHA-256 | `caba3a64dd49e6f76302aa66fd8651eda6ced459236e4597d558e63b78d7ed1e` |
| Kernel ELF SHA-256 | `1858c9e94457b80b8e0cb1f1b742429e96ddaeb76b7d79b4d5dd23ffceb7e9cd` |
| Signed v162 parent image SHA-256 | `6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778` |

The clean build used `/private/tmp/sexos-ga104-v191-fresh-control-image`.
The 34,603,008-byte image overlays only `servers/sexgpu-nv` and
`sexos-kernel` on signed v162. The full boot sector and 25 other FAT16
files match the parent. FAT extraction reproduced both built ELFs
byte for byte. The GPU ELF is x86-64 `ET_DYN`; the kernel entry
`0xffffffff80200040` and four upper-half load segments passed the
kernel ELF gate.

The compiler feature sets matched the recorded closures for the sole
explicit GPU feature `diagnostic-compute-gr-fresh-control` and kernel
feature `diagnostic-gpu-elf-swap`. The extracted GPU module contains
the fresh token, control publication, exact fence/guard/CHRAM and retained
stop markers. The zero-padded 64-bit `entry` field represents one
**8-byte GPFIFO entry**. The separate `push_bytes=32` field describes the
eight-dword shader-free push. Earlier stop variants and fresh C797
markers are absent. The bundle retains `stage-191.sh`, source hashes,
expected feature closure, verbose build logs and test output.

## Host fallback and tests

The v162 parent and v191 verified with `keys/release.pub`. A
temporary v191 copy booted via UEFI USB and Limine in q35/TCG to
the Bochs firmware framebuffer. In 45 seconds it reported `gpu=0`,
emitted four display heartbeats and recorded zero panics.
QEMU stopped on the configured timeout, status 124. The signature and
all six manifest entries verified afterward. QEMU covers only the
firmware-framebuffer fallback.

The GPU host suite passed 304 tests with one ignored. All 46 serial
receipt tests and both host formatter tests passed. Fixed token/control
rows fit within the 158-byte budget, with the new control rows at most
153 bytes under the width gate. Body tests recovered and hashed every
complete reply length from 0 through 28 bytes. These checks establish
host behavior; hardware submission remains unverified.

Read-only bundle verification from the build worktree:

```sh
bundle=/tmp/sexos-handoff-20261130/x17-v191-compute-fresh-control-no-dispatch
tools/sexos-release/target/release/sexos-release verify keys/release.pub "$bundle"
(cd "$bundle" && shasum -a 256 -c SHA256SUMS)
```

## Physical submission gate

After a successful v189 physical receipt in a separate GPU epoch,
preserve the signed v191 hash and complete direct serial or a
filtered/full log that includes `[nvidia.compute.*]`. Require the
repeated token and ownership checks on the same retained fresh child,
the acknowledged fresh VAS root and GR0 route, zero initial GET/PUT and
fence, and enabled, idle CHRAM. The token RPC can change internal GSP
state. A valid conflict stops the diagnostic without publication.

Require one `phase=control_published` with slot 0, the actual 8-byte
ring entry, `push_bytes=32 put=1 shader_dispatches=0`, followed by an
actual terminal sample with GET=PUT=1, fence `0xc7c00001`, guard
`0x513ba710`, and enabled, idle raw CHRAM. Require 250 ms of clean
RM/VT-d observations before the 1-second poll deadline, followed by
the `submission=control_fenced` terminal. GSP event service can extend
wall time. Post-attempt errors can leave a live PUT or doorbell and
park with all backing retained. A nested VT-d guard park may use
`stopped waiting_for_rm`; use the preceding publication receipt in
that case. A future shader dispatch requires separate evidence.
[Fresh control evidence and limits](X17_GA104_FRESH_C7C0_DISPATCH_EVIDENCE_2026_12_03.md)
