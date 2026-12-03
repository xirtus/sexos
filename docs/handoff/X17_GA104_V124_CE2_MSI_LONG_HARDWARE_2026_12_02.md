# x17 GA104 v124 two-pass CE2 MSI and long-copy hardware result

The signed v124 image (`bab3516f859cc55fa732997b5147066de1afc36cc3321d2b657e1dfbfbdddc25`) was accepted in system slot A. A one-time `boot once nvidia` selected Limine entry 8, “SexOS with NVIDIA GPU”. On that x17 boot, R535 GSP-RM reached `[nvidia.gsp.ready]` in 2,019 ms, and the CE2 diagnostic completed both a 64-byte and a 3,968-byte sysmem → VRAM → sysmem round trip. The next normal boot returned the RTX 3070 to D3cold with its PCI configuration gone. The [signed build receipt](X17_GA104_V124_CE2_MSI_LONG_SUBTREE_BUILD_2026_12_02.md) covers the unchanged high-half kernel, GPU-only overlay, signature, and QEMU rehearsal.

The filtered boot receipts are in [data/x17_v124_ce2_msi_long](data/x17_v124_ce2_msi_long/). Their `SHA256SUMS` passed `sha256sum -c`. They were extracted from the boot prefix of local Tether session `/Users/xmacbookm5/Projects/Sex/sexwork/tether/logs/session-20261202-212216.log`, before the first `[tether.app]` line. That 507,526-byte prefix has SHA-256 `10b673039581e21f7c1d380123229d270032a29a5c0d05d99efe045191917e49`. The normal-return receipt came from `session-20261202-212415.log`. The full sessions stay local because they include unrelated desktop activity.

| Gate | x17 observation |
| --- | --- |
| GSP and DMA | R535 `535.113.01` reached RM ready, 8,192 MiB VRAM; identity VT-d domain 7 and 64 MiB DMA pool stayed valid. |
| Copy pass 0 | CE2/runlist 1/CHID 0 copied 64 bytes; `GP_GET=GP_PUT=1`, copy fence `0x1`, terminal fence `0x2`, guards verified; STOP and both FREE replies succeeded. |
| Copy pass 1 | Fresh CE2 CHID 8 copied 3,968 bytes; `GP_GET=GP_PUT=1`, copy fence `0x3`, terminal fence `0x4`, guards verified; STOP and both FREE replies succeeded. |
| MSI | Each pass received one CPU MSI while its fence was pending, then verified vector 7 and acknowledged it after the fence. Both post-cleanup snapshots had top and leaf 0 clear, PCI pending zero, and unchanged off-group leaves `0x8000000`, `0x1ee`, `0x4`. |
| R535 IRQ table | Seven read-only subtree category ranges were `ff, 3, 0, ff, ff, 1, 2` (each start=end); this is a category map, not a physical vector-owner proof. |
| VT-d | Every sampled GSP stage and the copy preflight reported zero drained, page-zero, and other faults, with zero unit overflows. |
| Normal return | v124 remained accepted in slot A; the next normal boot parked `01:00.0` in D3cold with `resources_off=1` and `config_gone=1`. |

The host check of these filtered receipts passed ten explicit assertions: accepted version, both pass sizes, copy completion, two distinct verified fences, two MSI deliveries and acknowledgements, two clean IRQ post-states, all seven category rows, and zero sampled VT-d counters. This is physical evidence for a bounded CE2 copy/interrupt path. It does **not** verify release of the retained DMA pool or attached VAS, same-boot GSP unload/reload, GPU reset, a direct Linux producer-to-ring join, HDMI scanout, compute, or 3D graphics. Keep the crash quarantine and reset gate closed. The [Void v7r3 reference](data/x17_r535_ventoy_v7/HARDWARE_RESULT_A8966226_2026_12_03.md) supplies a separate zero-loss R535/NVK copy command observation, with its own stated limits.
