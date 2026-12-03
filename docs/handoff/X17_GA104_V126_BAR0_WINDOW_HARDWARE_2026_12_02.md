# x17 v126 BAR0 window hardware result

Signed v126 was accepted in system slot A and booted the one-time NVIDIA entry on the Dell x17. The opt-in BOOT adapter sealed four supervisor-only, uncached BAR0 pages for GPU `01:00.0` (`10de:24dd`):

`[boot.gpu.bar0_window] ok=1 bdf=01:00.0 id=0x24dd10de bar0=0x83000000 ia32_pat=0x0000010500070406 pat3=0x00 pages=[0x83000000,0x83100000,0x83111000,0x831fa000] vas=[0x40000862b000,0x40000862c000,0x40000862d000,0x40000862e000] mmio_read=0 flr=0 quarantine_changed=0`

The unchanged CE2 test completed both sysmem-to-VRAM-to-sysmem passes (64 bytes on CHID 0 and 3968 bytes on CHID 8), verified both fence pairs and guards, and logged both MSI vector 7 acknowledgements after verified fences. Sampled RTX VT-d fault and overflow counters stayed at zero. The GPU DMA pool remains retained.

This proves the pre-mapped BOOT BAR0 observation window exists with the required PTE attributes on the x17. No BAR0 register was read through it, no FLR was issued, and no quarantined backing was released. Same-boot A → B → A replacement remains unproven; the kernel's runtime postflight observer is still uninvoked. HDMI was deferred at the user's request until a powered monitor is available tomorrow.

Filtered hardware lines and hashes are in `data/x17_v126_bar0_window/`. They come from the first 464,577 bytes of the local Tether session (`SHA-256 28d23d318877d52ab4c0e04d5b9af1eeb42f322fa56fd6e7ae317911c446231a`); the complete session is kept locally.
