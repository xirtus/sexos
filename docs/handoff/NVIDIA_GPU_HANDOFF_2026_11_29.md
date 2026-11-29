# RTX 3070: one owner at a time (wake, release, hand to a VM, take back)

Status: design, 2026-11-29. Owner: thread "Make the RTX 3070 driver world class" (driver side).
Consumers: Crossdress Linux mode G1/G2 (`docs/handoff/CROSSDRESS_LINUX_VM_PLAN_2026_11_29.md`,
PR #913) and the native Vulkan compute thread.

## Today

- Normal boot: the kernel (`kernel/src/hal/dgpu.rs`) saves the GPU's config headers and puts
  it in D3hot. Then sexacpi (`power_off_gpus`) runs `_PS3` and `_OFF` for the power resources
  that are not shared, which gives D3cold. Nothing ever turns it back on. The ACPI nodes found
  on the way are thrown away, except in the QEMU gate.
- NVIDIA entry: the kernel keeps the GPU on. devmgr leases it to sexgpu-nv (PD 53) at boot,
  and the lease cannot be given back or moved.
- Kernel pieces already there: `FW_DGPU` `RESTORE` brings the GPU back to D0 and restores the
  headers after power returns, and `PREPARE` saves the headers and goes to D3hot. The GSP crate
  already has `unload_wpr2` (booter_unload on SEC2, then a check that WPR2 is clear), used today
  for warm boots.

## The model

The dGPU and everything in its IOMMU group (GA104 at 01:00.0 and its HDA function at 01:00.1) are always in exactly one of these states:

| State | Power | Lease holder | Who may move it on |
| --- | --- | --- | --- |
| **Parked** | D3cold (D3hot when ACPI has no path) | none | any claimer with the right |
| **Native** | D0 | sexgpu-nv (PD 53) | sexgpu-nv (release), or the kernel when PD 53 dies |
| **Guest** | D0 | Crossdress, for one VM | Crossdress (VM stop), or the kernel when it dies |

The rule that keeps every transition safe: **every hand-over goes through Parked.** Cutting
the power (D3cold) is the only reset that clears everything on this laptop GPU, including a
WPR2 the other driver left behind, the GSP and the engines. Secondary bus reset and FLR are not
relied on to clear WPR2; that is why Linux runs booter_unload. Whether they do on GA104 is
unproven. A full power cycle costs about 1 s (link
retraining, measured bound in `power_on`: 1,000 ms), which is nothing next to a VM start or a
GSP boot.

```
            wake (sexacpi _ON, FW_DGPU RESTORE)        claim (kernel)
   Parked ───────────────────────────────────▶ D0 ────────────────▶ Native | Guest
     ▲                                                                   │
     └──── park (FW_DGPU PREPARE, sexacpi _PS3/_OFF) ◀── release (kernel) ┘
```

## Pieces

### 1. sexacpi: wake and park at run time (0 kernel lines)

- Keep `(gpu_node, port_node)` from `gpu_off` for each GPU, not only for the gate.
- New ops on sexacpi's endpoint, for PD 53 and Crossdress only:
  - `GPU_WAKE(index)`: `acpi_on(port)`, `acpi_on(gpu)`, then `FW_DGPU RESTORE`. The reply
    gives `on` and `back` (headers restored and BAR0 intact).
    Log: `[gpu.power] action=on ...` (already in the kernel) and
    `[sexacpi.gpu.wake] index= ok= ms=`.
  - `GPU_PARK(index)`: `FW_DGPU PREPARE`, then the same `gpu_off` path as at boot.
    Log: `[gpu.power] action=off state=d3cold ...`.
  - `GPU_ROM(index, offset)`: the GPU node's `_ROM` in 4 KiB pieces. The x17's GPU has no ROM
    BAR. sexgpu-nv needs this as its VBIOS fallback when PROM reads fail, and Drag serves the
    same bytes to the guest's ACPI `_ROM`. One reader serves both.
- The 2-second-boot path stays the same: Parked at boot.

### 2. Kernel: release, claim and orphan (G1's budget, about 40 lines)

This part belongs to the Crossdress G1 PR, because G1 already adds the lease-into-VM
mechanism. Syscall 86, one lease per IOMMU group:

- `LEASE_RELEASE(bdf)`, called by the holder: clear Bus Master and Memory in the command
  register for every function in the group, unmap the BAR views and the DMA region from the
  holder, and switch the group's IOMMU domain to blocked (no DMA reaches memory). The lease is
  then free but **dirty**.
- `LEASE_CLAIM(bdf)`: takes the whole IOMMU group, so the GPU and its HDA function 10de:228b
  move together. It is refused with BUSY while the lease is held, and refused with DIRTY until
  the GPU has been through a power cycle that started **after** the release. The kernel keeps a
  `cold_generation` counter per GPU in `dgpu::Off`. `DGPU_DONE` with power really cut bumps it,
  and `RESTORE` clears `Off.cold`. Release records `dirty_at = cold_generation`, and a claim
  needs `cold_generation > dirty_at`. An older cycle can never vouch for a newer owner's leftovers.
- A claimed group starts in an empty IOMMU domain. Crossdress then attaches it to the VM's
  guest-physical map with a SYS_VM op (G1).
- When the holder dies, the kernel does `LEASE_RELEASE` for it in the PD retire path. It tears
  down the guest domain and the BAR mappings before the lease counts as released. The
  GPU stays dirty and the next claimer must park and wake it first. Nothing can inherit a GPU
  that is still doing DMA.
- Rights: PD 53 (`GPU_KEY`) for Native; the Machine cap and a Collar consent for Guest.

### 3. sexgpu-nv: clean release (driver side, this thread)

Release, in order. Each step is logged as `[nvidia.release] step=NAME ok=`:

1. Refuse new clients; finish or cancel in-flight work. Vulkan/compute channels are torn
   down once they exist (N6).
2. RM teardown: free the subdevice, device and client objects (`rm.rs` Session, in reverse
   order of `[nvidia.rm*]`).
3. GSP unload: the `UNLOADING_GUEST_DRIVER` RPC, then wait for GSP to halt (same as
   open-gpu-kernel-modules' `kgspUnloadRm` and nouveau's `r535_gsp_fini`).
4. `booter_unload` on SEC2, then check that `PFB_WPR2_ADDR_HI` is 0. This is the existing
   `unload_wpr2`, made public. It keeps the GPU clean for a warm hand-over even before the
   park. If any step fails, the park clears it anyway; the failure is logged, not fatal.
5. `LEASE_RELEASE`, then `GPU_PARK`, then exit (or wait for a new claim).

Native start at run time (no `boot once` needed): `GPU_WAKE`, `LEASE_CLAIM`, read the pack
from `/EFI/SEXOS/NVGSP.PAK` through Files instead of the boot module, then the GSP boot.
Spindle: `gpu nvidia on` / `gpu nvidia off`. Later, runtime power management: Native with no
clients for 10 s does a release and park on its own, the way Linux runtime-suspends the dGPU.

### 4. Crossdress G2 (their side)

`crossdress linux gpu`: Collar consent ("Give the NVIDIA GPU to Linux?"), then:

1. If Native, ask sexgpu-nv to release, and wait for Parked.
2. Run `GPU_WAKE` and `LEASE_CLAIM` for the group, which brings the HDA function too.
3. G1 maps it into the VM.
4. Put `GPU_ROM` into the guest's ACPI `_ROM`.

When the VM stops: `LEASE_RELEASE`, then `GPU_PARK`. Logs:
`[gpu.handoff] from=parked to=guest`, `[gpu.handoff] from=guest to=parked`.

## Outputs on the x17

The x17 R1's internal panel runs on the Intel iGPU (Optimus). Which external ports are wired
to the RTX 3070 is still open (Intel driver thread, MUX question). A monitor on a dGPU-wired
port belongs to whichever side holds the GPU: SexOS shows nothing there while Linux has it.

## Order

1. First GSP boot receipt on the x17 (test 48 or later, `boot once nvidia`). This tells us
   whether PROM, signatures and Booter work.
2. sexacpi `GPU_WAKE` / `GPU_PARK` / `GPU_ROM`, plus Spindle `gpu nvidia on|off` with a run-time
   sexgpu-nv start. This replaces `boot once nvidia` and is provable on the x17 from the normal
   entry: wake, boot GSP, release, park, and the GPU is back in D3cold.
3. Kernel claim/release/orphan, in the G1 PR.
4. G2 in Crossdress, on top of 2 and 3.
