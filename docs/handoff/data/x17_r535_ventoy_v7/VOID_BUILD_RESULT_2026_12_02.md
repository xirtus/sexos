# x17 R535 v7 Void build receipt — 2026-12-02

## Artifact and fixed inputs

- Final local ISO: `work/v7-agent/x17-nouveau-r535-v7-AUTO-command-6.13.8.iso`, 2,168,061,952 bytes, SHA-256 `0f91ba727c8248f8dba5188fed90b35908dfd3c788f3099f3861cef16b0d1b4b`.
- GRUB entry: `x17 v7 AUTO: R535 command trace and 4 KiB copy, export, reboot`.
- Verified v6 ISO input SHA-256 `a53f6e2b8987fb51632eaeadb060ab69e175e780dc927310d9d35d1f744763de`. Separate v6 tree and ISO remain unchanged.
- Kernel release `6.13.8-artix1-1-x17-r535-v5`; unchanged bzImage SHA-256 `e20c89fc6e22de43f772558bab4c5e9605c80810769a4c1cdb054c94dc005a28`.
- Pinned GA102 GSP `gsp-535.113.01.bin.zst` SHA-256 `7f399b28387c6d02a1e5b56a02f0cbc01f5c39939bc61a4b79f97799dc0631c4`; v6 receipt records decompressed SHA-256 `e30231ec0d317021770e16c81ae2c0553f728d0344248827582f78132c9447d4`.
- Pinned NVK package SHA-256 `8ae50cf7359cb85f2ee2734b971fa2d95ab92d6399619b2c27c43fbc3748202a`; unchanged copy probe source/binary SHA-256 `3407f8517f6b26b4cfbd4df08ce849fd6c38c104e431d0b02c7d9e724fc984d1` / `1e4fe59700fa3270363f49d878d15fa27e090f5ab3a51c4dbb2415b82b97a997`.

## Build and integrity gates

- The published v7 patch SHA-256 `7f9431a7bee669a033d4fbb83e2deb30a8dbd7aca92928d401ffb5eaba751297` applied after the already present v5+v6 source. The full Nouveau module compiled and linked with GCC 14.2.1/binutils 2.44. Installation stripped, PKCS#7-signed and zstd-compressed it. Module SHA-256 is `bfa7baeb964a35303555a2ff15eb7b4d8905e09ecd3bb592f2a39d8e2604a452`; vermagic is `6.13.8-artix1-1-x17-r535-v5 SMP preempt mod_unload`. `modinfo` exposes `r535_gpfifo_capture` and `r535_boot_capture`; the v6 RPC arm is a debugfs node rather than a module parameter. As in v6, `modinfo` reports a PKCS#7 signature with an empty signer field. The signing certificate SHA-256 is `b8db5499300a0b7d637eb3be13d9ff5ae3e345f4a11beab5ba4d7a348f2e2938`.
- The new module hash matches in both the live overlay and early CPIO. The original zstd tail of the Artix initramfs was preserved byte-for-byte (SHA-256 `ff1b59b05ed9e542e81e12ac9713461b1da3e6007872e4a2c8d4bd1fbf7e52ad`). Final initramfs SHA-256 `f6fc8f80ccd87a1bc6308f0126cc3b58275240a70ee6c89cae7f724eaba4596a`; final live SquashFS SHA-256 `11a3e2389bfb466bef731808c2e19938f3cb331447d54d6a039c8f2b8c63b81c`. The overlay retained a compressed xattr table with the same 22,241 uncompressed bytes as v6. Extracting the initramfs, overlay and GRUB config from the **final ISO** reproduced those hashes and GRUB config SHA-256 `528a66bc8279805b759e3d69c80eac48d0e209f8d3e737c63d400bb16d5e6b2b`.
- The final ISO retains volume label `ARTIX_202504`, hybrid GRUB MBR, BIOS El Torito and UEFI El Torito entries. `run_probe.sh` passed shell syntax, and four parser tests passed. `libexec_capture.so` built with `-Wall -Wextra -Werror`, SHA-256 `39635fe50e180430a0b417678dc401f8c823adae1478e96960ef0a775c96289c`.

## Dynamic binding and VM rehearsal

- On Void, with the pinned NVK shared library loaded by Vulkan and the v7 library in `LD_PRELOAD`, the dynamic loader bound NVK's `drmCommandWriteRead` relocation to `libexec_capture.so`. Void currently binds the RTX 3070 to proprietary NVIDIA 595.58.03, so NVK found no usable Nouveau GPU and did **not** make a real EXEC call. The live-call gate in the v7 handoff is therefore **not yet met**.
- UEFI QEMU/KVM booted the corrected final ISO with only a disposable 512 MiB Ventoy-shaped USB image. Its Artix screen showed `x17 v7 AUTO: bounded command worker running`; the worker exported v5 startup and v7 phase receipts, then rebooted automatically. The **final gated** boot ID is `82ac733a-6936-46bf-9327-62839b1b0e52`. Read-only verification of both exported `SHA256SUMS` passed in the image and after copying the receipts into `qemu-gated-export/`. Their manifest SHA-256 values are `877cd3b6efcf8e98c8c125cde9f33250cf49f3af1ee5e1d985e6810f9719b53b` (startup) and `e289f2ccce7301594cd8a6ebe002b6159a0815b555fd2f75db9799a250b7b217` (v7).
- The QEMU receipt has `copy_arm_present=yes`, `gpfifo_arm_present=yes`, and the new module hash. Its result is the expected `status=SKIP reason=no_gpu_or_startup_export`: QEMU has no GA104. It proves module load, debugfs creation, USB export, manifests and reboot, not a copy or hardware command trace.
- An earlier local ISO omitted the unchanged zstd initramfs tail and did not reach the worker; it was retained as `failed-v7-missing-initramfs-tail.iso` and was never staged. The final ISO includes the tail and passed the VM rehearsal.
- Before the final rehearsal, the worker was tightened to reject a lossy or undecodable control RPC window before copy, and to verify a portable per-phase SHA-256 manifest before arming the next phase. The first corrected ISO, before this phase gate, is retained as `pre-phase-gate-v7.iso` and was never staged.

## Staging gate

The final ISO is **local only**. The v7 handoff requires a real pinned NVK `drmCommandWriteRead` call under `LD_PRELOAD` before Ventoy staging. Void's active 595 driver cannot supply that call. No physical v7 boot occurred, and neither internal SexOS partition was mounted or written. A live v6 Nouveau session can exercise the interposer against the same NVK/probe before staging this image, or the handoff owner can explicitly accept the proved loader binding plus a fail-closed first v7 hardware run as the substitute gate. Until then, do not label the ISO hardware-ready.
