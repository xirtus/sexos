# GA104 crash recovery: pre-GSP WPR2 baseline

The v151 x17 crash → qualified D3cold cut → wake receipt reported
`WPR2_HI=0x00000e00`. NVIDIA R535 OpenRM treats a nonzero HI.VAL as WPR2
present; Nouveau R535 checks for HI=0 after `booter_unload`. The old
64 MiB DMA pool therefore remains quarantined. A confirmed ACPI cold cut
and restored PCI configuration do not prove GSP/WPR2 teardown.

The accepted v152 image contains a guarded, repeated post-wake read of both
WPR2 bounds, but the handoff contains no physical crash/wake receipt for that
path. The next x17 crash-recovery run must first record that pair, its cold
generation, PCI sibling state, and still-quarantined DMA custody. Do not
admit a new PD53 epoch or retire its old IOMMU mapping on an ambiguous or
nonzero WPR2 result.

This branch adds a complementary **read-only pre-GSP baseline** to the
existing GA104 flush-page diagnostic. With the exclusive BAR0 lease, it
requires matching `PMC_BOOT_0` before and after two identical
`PFB_WPR2_ADDR_LO/HI` reads, rejects bus-unavailable values, and logs the
pair before GSP boot. It does not change the booter, reset sequence,
quarantine, or DMA ownership. Compare that baseline with the v152 post-wake
pair in one signed x17 run. Matching or differing pairs are observations;
neither alone proves whether WPR2 survived the cold cut or firmware
recreated it on wake.

The remaining active recovery transition requires a survivor that owns the
authenticated R535 `booter_unload` image, SEC2 staging DMA and BAR0 after
PD53 dies. Nouveau's pinned R535 `r535_gsp_fini` sequence sends
`UNLOADING_GUEST_DRIVER`, waits for GSP halt, resets GSP, runs FWSEC-SB,
then runs `booter_unload` and checks WPR2_HI. SexOS's live-GSP graceful
unload already implements that sequence in PD53; a dead PD53 cannot perform
it. A crash-recovery implementation must keep the old DMA generation mapped
until the survivor proves WPR2 down and GPU engines quiescent, then
independently qualify PCI reset and VT-d retirement. The current branch
does not claim that recovery step.

Source anchors: NVIDIA OpenRM 535.113.01
`kernel_gsp_tu102.c:955–963`; Nouveau Linux v6.13
`nvkm/subdev/gsp/r535.c:1064–1084,1885–1908,2335–2388`;
SexOS v151/v152 receipts in this directory.

Host gate: `cargo test -p sex-gpu-nv --lib wpr2_readback::tests`;
`cargo check -p sexgpu-nv --features diagnostic-ga104-flush-page
--target x86_64-unknown-none`. No x17 hardware run was made on this branch.
