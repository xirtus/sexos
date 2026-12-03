# GA104 crash survivor: source audit and next read-only gate

## Observed boundary

The x17 v146 A→B→A ELF swap proves **graceful** same-boot replacement. The
outgoing PD53 completed copy work, retired its R535 objects, sent
`UNLOADING_GUEST_DRIVER`, ran FWSEC-SB and signed SEC2 `booter_unload`,
observed WPR2_HI=0, then the kernel qualified FLR and VT-d context work
before the next GPU epoch. The v147 crash test deliberately skipped that
exit. The kernel quarantined PD53, disabled bus mastering and retained the
identity-mapped 64 MiB DMA pool. v149/v150 proved an ACPI cold cut and
wake with both PCI functions disappearing and returning, but did not
retire old DMA or start a replacement driver. v151 read
`WPR2_HI=0x00000e00` after wake. This is nonzero; it is **not** a clean
WPR2 teardown receipt.

## R535 unload order and current SexOS ownership

Pinned Nouveau Linux v6.13 `r535_gsp_fini` calls
`r535_gsp_rpc_unloading_guest_driver` with non-suspend level 0, waits
for GSP mailbox suspended state, resets GSP Falcon, runs FWSEC-SB, then
runs signed SEC2 `booter_unload` and reads WPR2_HI again. Its
`r535_gsp_booter_unload` returns an error if HI stays nonzero.
The outer Nouveau `r535_gsp_fini` only warns on FWSEC-SB and booter
errors before marking GSP stopped; a SexOS recovery receipt must use
the observed WPR2 and engine state, not that outer return value alone.
SexOS `rm::Session::driver_exit_and_unload` and
`boot::finish_driver_exit` implement this while PD53 is alive. They
require PD53's RPC queue, VBIOS/FWSEC image, authenticated unload image,
and two owned DMA staging buffers.

After an ungraceful PD53 exit, none of those typed resources has a
live, separately authorized firmware owner. The kernel keeps a
supervisor UC BAR0 window deliberately **read-only** and its PCI/VT-d
custody, but has no GSP RPC session or signed SEC2 staging capability.
SexACPI can request an ACPI power cut/wake after kernel qualification;
it cannot complete the R535 unload ladder. Calling the existing
`boot::finish_driver_exit` from a new PD would reuse crashed-generation
queues and DMA without a validated handoff. Running FLR immediately is
also blocked by `gpu_flr_policy::qualify_pre_flr`: the caller must prove
GSP unloaded. The live adapter derives that proof from WPR2_HI=0,
inactive GSP, and the graceful-unload flush state. The v151 wake has
HI nonzero and flush_low=0.

Therefore **no active survivor unload or DMA retirement is enabled by
this audit**. The old pool and requester context must remain mapped and
quarantined. A future survivor needs a separately held signed firmware
bundle, VBIOS identity, SEC2 staging DMA distinct from possibly dirty
old command buffers, exclusive writable BAR0/PCI authority, bounded
mailbox and fault handling, and a post-unload WPR2/engine/PCI/VT-d
receipt. It must handle a nonresponsive GSP without assuming the RPC
step succeeded. Even a future HI=0 post-wake observation alone cannot
substitute for those ownership and engine-idle proofs.

## Next x17 test after the Void v8 oracle

Use a signed NVIDIA diagnostic image that combines the already staged
v152 guarded post-wake BAR0 pair with the current pre-GSP WPR2 LO/HI
baseline. On a fresh GPU epoch, record baseline `PMC_BOOT_0`,
`WPR2_LO/HI`, and zero VT-d fault counters. Run the previously proved
two CE2 copies, then the v147-style crash **after verified fences**.
Record the kernel's PD53 quarantine, bus-master disable, intact old DMA
pool and quiet sibling. Only then run the qualified ACPI cold cut and
wake. Capture the cold generation and the guarded, repeated post-wake
`WPR2_LO/HI`, GSP RISC-V control and flush registers. Stop after this
read-only observation; do not run FLR, a new GSP boot, requester detach,
or old-pool free.

Interpretation gate: a missing/unstable pair, nonzero WPR2_HI, unexpected
PCI identity, or nonzero VT-d fault count is a stop with old DMA retained.
A zero HI would narrow the firmware-state question but still not prove
safe DMA retirement or justify a replacement PD53. The v152 handoff
records no completed physical crash/wake pair, so this is the next
evidence needed before selecting an active recovery experiment.

Source anchors: Linux v6.13 Nouveau
`drivers/gpu/drm/nouveau/nvkm/subdev/gsp/r535.c`
(`r535_gsp_rpc_unloading_guest_driver`,
`r535_gsp_booter_unload`, `r535_gsp_fini`);
SexOS `crates/sex-gpu-nv/src/rm.rs:273-316`,
`crates/sex-gpu-nv/src/boot.rs:208-268`,
`kernel/src/service_restart.rs:50-65,470-600`,
`kernel/src/gpu_bar0_boot_adapter.rs:1-20`,
`kernel/src/pci_command.rs:600-615`,
and the v146-v152 hardware handoffs.

## Cold-wake custody gate

The opt-in observer now requires the x17 HDA sibling to report its exact
identity, D0, Bus Master clear, and Transactions Pending clear before the
GPU BAR0 read. It samples the sibling and old VT-d custody on both sides
of the guarded BAR0 pair. A changed sibling snapshot or GPU DMA domain ID
invalidates the receipt. The four-page supervisor window independently
guards the GPU's own PCI configuration, BAR address and UC page mappings.
A successful receipt still reports `reset_verified=0 dma_reusable=0`.

GA102 Nouveau selects the R535 finalizer and a separate GSP engine reset
callback. That local reset and the generic PCIe FLR routine establish no
replacement owner for the crashed driver's GSP queues and firmware staging.
The existing SexOS PRAMIN preflight is a VRAM observation, so it likewise
provides no SEC2, writable BAR0 or VT-d authority. A signed x17 run must
still establish the post-wake PCI and VT-d bracket and observe both WPR2
bounds. Proceeding beyond observation requires an independently provisioned
survivor and a supported method for establishing GSP and DMA engine
quiescence when the old RM session cannot answer.

[Nouveau GA102 dispatch](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/ga102.c#L141-L158)
[Nouveau R535 finalizer](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/r535.c#L2335-L2388)
[NVIDIA OpenRM SEC2 booter](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/nvidia/src/kernel/gpu/gsp/arch/turing/kernel_gsp_booter_tu102.c#L111-L152)
[Linux PCIe FLR](https://github.com/torvalds/linux/blob/v6.13/drivers/pci/pci.c#L4259-L4290)
