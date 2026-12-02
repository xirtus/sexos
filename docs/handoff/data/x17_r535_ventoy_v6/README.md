# x17 Nouveau R535 v6 automatic copy experiment

The [Void build receipt](X17_R535_V6_AUTO_COPY_BUILD_RECEIPT_2026_12_02.md) records the exact final ISO, module, firmware, probe and source hashes, plus unattended QEMU export and reboot evidence. The [Ventoy cleanup receipt](VENTOY_CLEANUP_2026_12_02.md) identifies the removed obsolete custom image and the retained v5 fallback.

The v6 ISO is staged on the x17 Ventoy USB as `x17-nouveau-r535-v6-AUTO-copy-6.13.8.iso` (SHA-256 `a53f6e2b8987fb51632eaeadb060ab69e175e780dc927310d9d35d1f744763de`). Its Artix GRUB entry is `x17 v6 AUTO: R535 4 KiB VRAM copy, export, reboot`. No login is required. It exports the unmodified v5 startup snapshot, then separately captures a no-copy control and one staging → device-local VRAM → readback roundtrip in bounded 64 KiB R535 RPC windows, verifies manifests, and reboots.

The exact [probe source and binary](source/), kernel [capture delta](source/r535-copy-arm-v6.diff), [worker](source/auto.sh), [decoder](source/decode.py), and [final QEMU receipts](qemu-final/) are retained here. QEMU has no GA104, so its `SKIP` result verifies packaging and automatic export only. At that stage the actual R535 copy, RM wire receipts, and engine choice still needed an x17 boot. The [v5 hardware startup result](../x17_r535_ventoy_v5/HARDWARE_RESULT_2026_12_02.md) remains the comparable baseline.

## x17 hardware result

The [v6 hardware report and exact raw receipts](HARDWARE_RESULT_2026_12_02.md) now show a successful 4 KiB staging → `DEVICE_LOCAL` VRAM → readback roundtrip and a successful no-copy control on the x17 GA104M. Both fences returned zero; all 4,096 readback bytes matched; each bounded R535 RPC window has zero drops and truncations. The captured RM setup includes `AMPERE_DMA_COPY_B` and GPFIFO channel objects, but the copy-specific GPFIFO/pushbuffer bytes and CE instance remain unobserved.
