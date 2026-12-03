# x17 v140 same-boot GSP attempt: FB register poison after FLR

Signed v140 (`ef73cb816e3210a8069d9b84e5d9b26eff91cf3e3076a4f4a744abc11bd6691a`) passed signature verification and QEMU desktop heartbeat. The x17 accepted it in slot A, ran the one-time NVIDIA profile, and returned to the healthy normal v140 profile.

The kernel repeated the passing FLR, BAR0 postflight, VT-d detach and reattach sequence. It granted a one-shot same-PD epoch-2 token with the PCI Bus Master still off. The driver enabled Bus Master and republished the zeroed framebuffer flush page at `0x52566000`; its register readback was `(low=0x00525660, high=0)`.

The second `boot::boot` did **not** reach GSP-RM. It read `PFB_VIDMEM_SIZE_MB = 0xbadf5108` instead of the first epoch's 8192 MiB, computed nonsensical VRAM addresses, and FWSEC-FRTS returned without setting WPR2. The driver reported `Failed { step: Fwsec, error: Gsp("fwsec-frts ran but WPR2 is not set") }`, cleared Bus Master, and retained all DMA pages. The queried log showed no IOMMU fault line. This is a precise new blocker: a successful PCIe FLR and zero flush registers do not establish that GA104 framebuffer control registers have recovered for immediate second-epoch firmware boot.

The next image rejects implausible framebuffer-size reads before any firmware action and samples the FB size and VGA-workspace registers over a bounded five-second post-FLR interval. If they recover to the original values, it may continue the same-boot GSP attempt; otherwise it stops with Bus Master off and keeps the pool reserved.
