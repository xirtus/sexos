# x17 v131–v132 copy and graceful GSP unload

Signed v131 (`7335031ab9faf655b821f3bde45efe65833f73ffdff29bee49791c0efc65c14e`) repeated the two CE2 copies and identified RM retirement. Its extra R535 display-common query returned no active outputs and a saved SOR map of four `(display=0, type=0)` entries, with `panel_reserved=2`. The armed BAR0 SOR words were still undecodable, so v131 stopped before unload.

Signed v132 (`94597c8c4c6606f81549907253ac13da4107e27cee5ec382e2359f143201f4b3`) added a default-off alternate unload preflight based on that independent RM state. The x17 accepted v132 in slot A. On the one-time NVIDIA boot, the driver:

1. Completed 64-byte and 3968-byte CE2 sysmem → VRAM → sysmem copies with distinct verified fences and MSI vector-7 acknowledgements.
2. Received identified channel/object, both VAS, and class-`0x82` registration FREE replies; kept their DMA and VRAM backing reserved.
3. Observed an unchanged zero-fault VT-d baseline, all four heads asleep, no active displays, four zero saved RM display masks, disjoint boot framebuffer, zero RTX boot-console bytes, and stable repeated SOR readbacks. The raw SOR mask remained opaque and was logged as such.
4. Completed the R535 graceful `UNLOADING_GUEST_DRIVER` / processor-suspended handshake, FWSEC-SB and signed SEC2 booter unload. The returning path in `boot::finish_driver_exit` verified the same PMC chip ID, `PFB_WPR2_ADDR_HI == 0`, and GSP RISC-V inactive. The terminal hardware receipt was `[nvidia.copy.unload] complete ... pool=retained flr=0 reset_verified=0`.

The framebuffer flush pointer remained `0x525660` after unload; it was not cleared or requalified for a new epoch. There was no PCIe FLR, requester invalidation, DMA pool release, fresh GSP boot, or A → B → A driver swap. **Graceful teardown after completed copy is now hardware-proven on this x17; reuse and crash recovery are not.** The x17 returned to the healthy normal v132 profile.

Filtered physical receipts and source-session hashes are in `data/x17_v131_unload_step/` and `data/x17_v132_unload_step/`. The original full Tether sessions remain local. The relevant source-verified R535 unload order is also visible in [Nouveau `r535_gsp_fini`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/r535.c).
