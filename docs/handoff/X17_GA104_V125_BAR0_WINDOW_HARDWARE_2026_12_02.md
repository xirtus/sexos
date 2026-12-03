# x17 v125 BAR0 window hardware result

Signed SexOS v125 booted the NVIDIA entry on the Dell x17 and ran the unchanged CE2 copy and MSI diagnostics. The new BOOT BAR0 mapping gate failed safely:

`[boot.gpu.bar0_window] ok=0 bdf=01:00.0 mapped=4 sealed=0 reason=invalid_supervisor_bar0_va mmio_read=0 flr=0 quarantine_changed=0`

The four MMIO pages were mapped, but the window model rejected their virtual addresses. `try_kernel_mmio_readonly` obtains supervisor-only, uncached mappings from `va_allocator`'s canonical low-half shared arena (`0x400000000000..0x444444440000`); the model had incorrectly required a high-half virtual address. Supervisor access is enforced by the PTE's clear USER bit, not the virtual address sign bit. The v126 source fix checks the allocator arena and retains exact physical page and PTE attribute verification.

The unchanged copy diagnostic completed two CE2 sysmem-to-VRAM-to-sysmem passes (64 and 3968 bytes), verified both fence pairs and guards, and stopped/freed each channel. MSI vector 7 arrived while each fence was pending and was acknowledged after the fence was verified. Sampled RTX VT-d fault and overflow counters remained zero. This run did not read BAR0 through the new window, issue FLR, or release quarantine. It does not prove same-boot GPU replacement.

Filtered hardware lines are in `data/x17_v125_bar0_window/`; `SHA256SUMS` binds them. The complete local Tether session is intentionally not published.
