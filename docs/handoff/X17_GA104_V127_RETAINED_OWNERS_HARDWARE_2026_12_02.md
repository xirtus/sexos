# x17 v127 retained owner hardware result

Signed v127 was accepted in system slot B and booted the one-time NVIDIA entry on the Dell x17. The first acceptance boot took extra time to reconnect Tether, then reported `[files.update.healthy] ... version=127`; no panic was observed. The subsequent NVIDIA boot completed the unchanged functional checks:

- Four-page BOOT BAR0 window `ok=1`, PAT entry 3 UC, `mmio_read=0 flr=0 quarantine_changed=0`.
- CE2 pass 0: 64-byte sysmem → VRAM → sysmem, copy/terminal fences 1/2, guards verified, CHID 0 idle and STOP/FREE acknowledged.
- CE2 pass 1: 3968-byte round trip, fences 3/4, guards verified, CHID 8 idle and STOP/FREE acknowledged.
- MSI vector 7 delivered during each pending fence and acknowledged after verified completion; sampled RTX VT-d faults, page-zero faults and overflows stayed at zero.

The diagnostic now keeps both closed-channel VAS tokens and the class-`0x82` registration token in its `Sweep` owner. This run proves that retaining those tokens did not break the two-copy hardware path. It does **not** prove VAS teardown, registration FREE, GSP unload, FLR, same-boot replacement or safe reuse of the fixed DMA pool. The kernel's quarantine ordering fix was present but not exercised by a crash.

Filtered hardware lines and SHA-256 hashes are in `data/x17_v127_retained_owners/`. They derive from the first 464,300 bytes of the local Tether session (`SHA-256 992a5efbbd44ea5c9e858c65fd3f9c077f3f751cc22eb3cc882e6cc63e63ed50`); the complete session remains local.
