# x17 R535 v7r1 hardware attempt d4a47511 — 2026-12-02

The corrected v7r1 ISO booted unattended, invoked its executable wrapper, exported both startup and control receipts to Ventoy, and rebooted. This boot is **not a copy or command-stream reference**. The worker reported `status=FAIL reason=probe_or_capture_failed` after the no-copy probe returned `vkEnumeratePhysicalDevices(instance, &count, NULL): VkResult -3` (`VK_ERROR_INITIALIZATION_FAILED`). It skipped the 4 KiB copy.

## Identity and integrity

- ISO selected: `x17-nouveau-r535-v7r1-AUTO-command-6.13.8.iso`, SHA-256 `8ce28a04d4b4a7460e5cdfc19bf42427a78ad96d17c87ccb0abe9d45ea1fafc0` before boot. The boot ID was `d4a47511-c563-444f-9185-ea43602ae2b6`.
- Ventoy data partition is external USB, PARTUUID `a1f12885-01`, exFAT UUID `4E21-0000`, label `Ventoy`. It appeared as physical `/dev/sda1` and mounted `/dev/mapper/sda1` in the live boot. Neither internal SexOS partition was mounted or written by the capture workflow.
- Nouveau bound the GA104M RTX 3070 (`10de:24dd`); the render node, v6 RPC arm, and v7 GPFIFO arm were present. Kernel `6.13.8-artix1-1-x17-r535-v5`; module SHA-256 `bfa7baeb964a35303555a2ff15eb7b4d8905e09ecd3bb592f2a39d8e2604a452`. The pinned NVK package SHA-256 was `8ae50cf7359cb85f2ee2734b971fa2d95ab92d6399619b2c27c43fbc3748202a`; probe binary SHA-256 `1e4fe59700fa3270363f49d878d15fa27e090f5ab3a51c4dbb2415b82b97a997`.
- Raw startup: `x17-nouveau-535/captures/v5-d4a47511-c563-444f-9185-ea43602ae2b6/`; SHA-256 of its `SHA256SUMS` is `1b7683d4c9910c8d99ac8451ef624e8fec4f01e807e7b88a0614ad83aad1023e`.
- Raw phase: `x17-nouveau-535/captures/v7-d4a47511-c563-444f-9185-ea43602ae2b6/`; SHA-256 of its `SHA256SUMS` is `42bc9042de35ad82493ddad5406151b48f7f786de0dc3f2af72a6df68940defa`. Both manifests passed `sha256sum -c` on a read-only Ventoy mount and again on local copies.

## What the failing window proves

The wrapper executed (mode `0755`) and collected 54 complete R535 RPC records: 27 requests and 27 replies, zero dropped/truncated. These comprise 12 `GSP_RM_ALLOC` pairs, three `GSP_RM_CONTROL` pairs, and 12 `FREE` pairs. The raw `control.bin` is 6,744 bytes, SHA-256 `d9649c8cfc891ac028178be447e3d0a4f66acf50ae4409fb77e4cc7341f078a5`. Its first 38 record shapes match the successful v6 no-copy setup window; v7r1 then starts cleanup where v6 continued channel setup. The RPC pattern localizes the failure to early NVK initialization but does not identify its cause.

`control/control-exec.txt` ends with `Z 0 0 0 0`; no DRM EXEC calls were observed. The GPFIFO snapshot contains zero records and zero drops. The bounded push stream retained 64 bytes, with no loss, consisting only of the Vulkan error line. No fence or byte comparison was reached. There is no evidence here of a copy, copy channel submission, or a physical CE instance.

The changed factors relative to v6 are the rebuilt v7 Nouveau module, GPFIFO arm, `NVK_DEBUG=push_dump`, and `LD_PRELOAD=libexec_capture.so`. The v7r1 no-GPU QEMU rehearsal verified unattended export and hash gates, but could not exercise NVK. The next hardware image should first reproduce the v6 control/copy under this kernel, then arm one capture mechanism at a time, with separate bounded receipts and stop-on-failure. Do not repeat v7r1 expecting a different command trace.
