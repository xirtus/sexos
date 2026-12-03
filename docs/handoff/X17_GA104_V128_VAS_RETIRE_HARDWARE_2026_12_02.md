# x17 v128 cooperative VAS retirement hardware result

Signed v128 was accepted in slot A and booted the one-time NVIDIA entry on the x17. Its unchanged CE2 smoke test completed a 64-byte and a 3968-byte sysmem → VRAM → sysmem round trip with distinct fence pairs, verified guards, two MSI vector-7 acknowledgements, CHRAM idle, non-immediate STOP and identified copy-object/channel FREE replies. Sampled RTX VT-d counters stayed at zero.

The new opt-in retirement path then ran on that same GSP-RM session:

1. PCIe Memory decode and Bus Master remained enabled, BARs matched the boot lease, and Transactions Pending was clear.
2. VAS `0x90fe0002` returned an identified RM_FREE object reply after UNSET; a bounded quiet period and PCIe check passed.
3. VAS `0x90fe0003` returned an identified RM_FREE object reply after UNSET; the second quiet period and PCIe check passed.
4. Class-`0x82` VRAM registration `0x8200c001` returned an identified RM_FREE object reply. The final event, PCIe and VT-d checks passed.

The terminal line was `[nvidia.copy.retire] complete vas=closed registration=identified pool=retained reset_verified=0`. All DMA pages, VRAM reservations, GSP boot storage and the framebuffer flush page remained owned. This proves that the **cooperative RM object teardown sequence works on the x17** for these two completed CE2 batches. It does not prove GSP unload, device reset, independent requester invalidation, or safe reuse of the fixed 64 MiB pool; PD 53 replacement remains denied.

The image was built from accepted signed v127 (`166fc194c1312a3843e1c92ff2a5146fb57b02d40f3fe9e973559aee001c0996`) by replacing only the GPU ELF (`999438fcaa4c9e1e32f87a5760691293b1f57bc2f7b937ea398fb4444417e6a8`). Signed v128 image SHA-256: `ba29792116fb61b00331b1d194b350e83a8cd53a167e8c6f23966ef77d659e56`. Signature verification and a QEMU snapshot boot passed before deployment.

Filtered hardware lines and hashes are in `data/x17_v128_vas_retire/`, derived from the first 463,378 bytes of local Tether session `session-20261202-220302.log` (SHA-256 `62e6077b695736304e8822217f7b6396ce846e9533c8724c44f5c42ad050cf22`). The complete session remains local.
