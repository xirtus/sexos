# x17 v142 CE2 copies in a second same-boot GPU epoch

Signed v142 (`32b05b287cbaaeb4b209079646db6e752f2bdd208c5f6e1e62ac98d410c173f5`) passed signature verification and QEMU desktop heartbeat. The x17 accepted it in slot A, ran the one-time NVIDIA profile, and returned to the healthy normal v142 profile.

The kernel restored the BOOT-owned plain MSI vector to a masked state after FLR (`[nvidia.kernel_fresh_epoch.msi] pd=53 vector=4 vectors=1 masked=1 bus_master=0`). The second GSP boot again reached RM ready after waiting for framebuffer control recovery. The driver then consumed the unused DMA suffix left by epoch 1, released the retired first-generation host owner after the qualified reset, and ran two CE2 VRAM round trips with distinct payload seeds `0x39` and `0xe2`:

```text
[nvidia.fresh_epoch.copy] complete epoch=2 passes=2 seeds=[0x39,0xe2] pool=retained
```

The `sysmem_copy::run_second_epoch` success path requires both copy passes to finish, compare destination bytes and guards, verify the copy and terminal system fences, observe channel idle, and close each copy object and channel. The physical log also reported two additional CE2 PCI MSI deliveries, each masked while its fence was pending, acknowledged after verification, and returned to the expected post-cleanup state. The queried log showed no IOMMU fault line.

The console's detailed `[nvidia.copy.vram]` filter displayed only epoch-1 pass rows, so the physical evidence for epoch 2 is the checked aggregate result and its separate two MSI rows. The next image adds a compact epoch-2 ownership, DMA-range, fence and interrupt receipt so those facts are visible together. This run is a second generation **within the same PD 53 ELF**; no live ELF A → B → A replacement or HDMI scanout is claimed.
