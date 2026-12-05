# 2026-12-05: leases that change hands without a reboot (live graphics switching, stage 1)

Plan: live RTX 3070 on/off on the x17 (hybrid graphics), stage 1 of 5. Stage 0 (x17 probes)
and stage 2 (the power broker in `sexacpi`) are in `2026-12-05-dgpu-hybrid-broker.md`.

## What changed

- `crates/sex-pcipm/src/handover.rs`: the rules, host-tested (10 tests). A lease is
  `Parked` or `Held` and carries a reset generation. A claim names the generation the
  claimer read and is refused when stale, unpowered or already held. A release and the
  holder's death both end in `Parked`. Death leaves the lease dirty (nothing was reset,
  so the generation stays): only a power cut cleans it, unless the claimer says it resets
  the controller itself (`LEASE_RESETS_IT`; sound, not a GPU running its own firmware).
  Power may be cut only while parked, and a cut bumps the generation. `Table` holds every enrolled lease
  for the kernel and marks a holder `wanted` when the power broker was refused because of it.
- `kernel/src/lease_handover.rs`: the hardware half, with no device names. Parked means
  bus mastering off, MSI/MSI-X/INTx off, the IOMMU requester id pointing at nothing, and
  the register view's pages not present (one shootdown). A claim puts back exactly what
  BOOT made: no capability, view or domain is created at run time (`runtime_mint=0`).
  The one park path serves release, holder death (`service_restart`) and BOOT enrolment.
- Enrolment is automatic at BOOT for a class lease on a bus behind a switched power
  record (`hal::dgpu`): held when its driver boots the function (the NVIDIA boot entry),
  parked when the power is off. Every other lease answers as before, without the lock.
- `pci_command::held_device` answers only while the caller holds the lease, so every
  command, identity and window call on a parked lease is refused.
- `SYS_IDENTITY` ops `LEASE_STATE` (16), `LEASE_CLAIM` (17), `LEASE_RELEASE` (18) in
  `sex_pdx::pci_command`, with wrappers `lease`, `lease_claim`, `lease_release`.
- `FW_DGPU`: a GPU its driver boots is listed too (bit 17 of `DGPU_INFO` = powered,
  bit 18 = a lease behind it is held, bit 19 = leases behind it change hands).
  `DGPU_PREPARE` answers `BUSY` while a lease behind the port is held. `sexacpi` leaves a
  driver-held GPU alone at boot.
- Saddle claims a parked lease once it is powered and releases it when wanted.

## Proof

- `cargo test -p sex-pcipm handover` (10 tests).
- `scripts/dgpu_power_gate.py` (CI step "Discrete GPU powered off through ACPI"): QEMU's
  `edu` device is function 1 of the gate's discrete GPU. Its lease starts parked; after
  the gate's power-on Saddle claims it at generation 1, runs the device (registers, DMA),
  the kernel refuses the broker's power cut while it is held, Saddle releases, a call on
  the parked lease is refused, and the cut goes ahead.
- x17: normal boot must be unchanged (no lease is enrolled: the GPU's lease goes to
  nobody). NVIDIA boot entry: `[lease.handover] pd=53 ... state=held` and the driver works
  as before.

## Behaviour change to know

On the NVIDIA boot entry a restarted `sexgpu-nv` no longer runs on the GPU the dead run
left: its lease is parked and dirty, and a claim is refused (`LEASE_DIRTY`) until the
power broker has cut the GPU's power, because its firmware may still be writing the DMA
pool. After the cut the new run claims with `lease(slot)` then
`lease_claim(slot, generation, false)`, which is what stage 3 builds on. A tree that
leases the GPU's HDMI audio function to Bell claims it with `resets_it = true`.

## Not yet (later stages)

- No slot is prepared for `sexgpu-nv` on a normal boot (stage 3, with the driver thread:
  dormant start, claim on wake, clean release, fresh process after park).
- The broker does not yet ask a driver to release or restart it (stage 3), and no client
  reports holds (stage 4).
- A lease enrolled parked at BOOT is attached to its IOMMU domain by `iommu::init_boot`
  later in boot; detach it there when stage 3 prepares such a lease on an IOMMU machine.
- Kernel budget 31,000 to 31,260 (kernel 30,929 to 31,175), row in DESIGN_GUARDRAILS.
