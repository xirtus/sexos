# x17 v127 retained owner diagnostic build

Signed v127 stages the next cooperative retirement prerequisite. The CE2 diagnostic now stores each successfully closed `Retired` VAS token in its generation `Sweep` before any later MSI or quiet check, and stores the class-`0x82` registration token before later event checks. It still performs no VAS teardown, registration FREE, GPU reset, or DMA-pool release. The kernel includes `16f0189bd`, which latches crash quarantine before potentially slow PCI and IOMMU observations.

- Source branch `codex/ga104-retirement-integration`, head `444203fdd` at build.
- Parent signed v126 image SHA-256: `1fdc65854ceff3f21cb31a4e03335e695171542b45a02b8179256079545862e3`.
- New GPU ELF SHA-256: `e67a353ccdece66a4f8f6b2c6e371deb01e5f37159f736dc3b28e919fa82ff5f` (x86-64 ET_DYN).
- New kernel ELF SHA-256: `2ff10b7ca3232e0a6a0cf8ce7dda8d904889c6156012e1558d3d2b83f4b71d07` (high-half ET_EXEC).
- Signed image SHA-256: `166fc194c1312a3843e1c92ff2a5146fb57b02d40f3fe9e973559aee001c0996`, 34,603,008 bytes; signature verified for version 127. Bundle: `/tmp/sexos-handoff-20261130/x17-v127-retained-owners-ota/` (local only).
- Overlay replaced only the GPU ELF and kernel; 25 files were unchanged.
- `cargo test --locked -p sex-gpu-nv` passed before the `Sweep` retention change; a focused new six-case registration FREE simulator test and the final `sexgpu-nv` no_std release build passed. Default and matching long-copy/MSI feature checks passed.
- QEMU 30-second snapshot: kernel entry once, three display heartbeats, no panic or lower-half PHDR marker. QEMU cannot validate GA104 behavior.

The x17 updater wrote v127 to trial slot B. The hardware acceptance and NVIDIA copy results are pending; Tether disconnected during the trial boot and no desktop receipt has yet been captured. Do not interpret this build receipt as a hardware pass.
