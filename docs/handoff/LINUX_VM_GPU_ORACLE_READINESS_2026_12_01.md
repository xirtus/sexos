# Linux VM as an x17 RTX 3070 trace oracle — 2026-12-01

## Decision

Use the x17's native Void installation for the next Linux GPU trace. SexOS's
Drag Linux VM is not yet a GPU passthrough host. Void already enumerated the
GA104M (`10de:24dd`) with a working NVIDIA driver, OpenGL, and Vulkan in the
user's 2026-12-01 baseline. That baseline used NVIDIA **595.58.03**; SexOS
currently boots GSP-RM **535.113.01**. Treat Void's traces as hardware and
sequence evidence, not byte-for-byte R535 RPC or pushbuffer truth. First record
the Void kernel module type and version; use a matching R535 stack for exact
wire comparison if one can be built and safely booted.

## What exists in SexOS

- Drag loads a bzImage into a one-vCPU VM with 16550 serial, PIC, PIT, and a
  virtio-mmio block device. [VMM](../../crates/drag-vmm/src/vmm.rs#L1-L24),
  [Linux loader](../../crates/drag-vmm/src/vmm.rs#L138-L146).
- The L1 guest `SYSCALL` MSR switch is implemented. The L1 ledger's x17 Linux
  userspace receipt is still marked pending; the local Tether session logs
  searched for this report contained no `crossdress-linux: userspace ok`
  receipt. [L1 ledger](ledger/2026-11-29-crossdress-linux-l1.md#L7-L29),
  [VM ABI](../../crates/sex-pdx/src/vm.rs#L27-L52).
- Guest PCI configuration ports are stubbed. Outside RAM, the VMM handles its
  virtio block window and returns all ones for other MMIO reads. No RTX BAR
  is exposed to the guest. [PCI ports](../../crates/drag-vmm/src/vmm.rs#L275-L300),
  [MMIO dispatch](../../crates/drag-vmm/src/vmm.rs#L360-L389).
- `SYS_VM` has memory lending and vCPU operations, with no device assignment.
  The kernel notes interrupt remapping is absent. Selective EPT trapping of
  passed-through BAR0 is therefore not an available capture path today.
  [VM ABI](../../crates/sex-pdx/src/vm.rs#L27-L52),
  [interrupts](../../kernel/src/device_irq.rs#L25-L27).

## Gates to a useful VM oracle

1. **Real Linux receipt:** run the existing L1 Alpine gate on x17 VMX and
   capture `Linux version` plus `crossdress-linux: userspace ok` from guest
   serial. This proves userspace, not GPU access.
2. **Guest platform:** implement PCI configuration, interrupt controller and
   guest-visible BAR layout. Keep a bounded initramfs and virtio block output
   sufficient for a trace before building a full Linux desktop.
3. **Passthrough isolation:** lease both `01:00.0` GPU and `01:00.1` HDA to one
   VM owner; map BARs in EPT with correct memory types, pin guest RAM as GPU
   IOVAs in VT-d, remap and inject MSI/MSI-X, and prove out-of-range DMA faults
   without touching host memory. Prove reset and SexOS driver handback across
   repeated VM starts. [G1/G2 plan](CROSSDRESS_LINUX_VM_PLAN_2026_11_29.md#L78-L84).
4. **Linux driver receipt:** boot the guest driver and firmware, get
   `nvidia-smi` and a small copy to complete, then instrument the guest driver
   for bounded RPC and pushbuffer capture. Guest logging has overhead; check
   timing and drop counts.
5. **Selective host trace:** after passthrough works, trap only chosen BAR0
   pages or registers such as the doorbell, and compare with guest-side logs.
   Whole-BAR trapping is unnecessary for the first oracle and may perturb
   firmware timing.

The existing [Crossdress Linux plan](CROSSDRESS_LINUX_VM_PLAN_2026_11_29.md#L68-L105)
describes L3 and G1–G3 as future work. Its 2026-11-29 “no real Linux yet”
snapshot predates the L1 MSR implementation; the L1 ledger is the newer status
for guest userspace.

## Exact R535 oracle path

An external USB SSD boot of Linux v6.13 Nouveau is the quickest R535 GSP RPC
oracle to try without changing the internal Void 595 installation. Its GA102
path selects firmware `535.113.01`, and its R535 driver can log request and
reply payloads with `nouveau.debug=gsp=trace`. This covers the RPC layer, not
all BAR MMIO writes or CE pushbuffers. See the upstream
[firmware selection](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/ga102.c#L152-L182),
[RPC trace path](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/r535.c#L259-L396), and
[debug option parser](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/core/option.c#L94-L125).
Use the matching R535 firmware extraction described by
[NVIDIA](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/main/nouveau/extract-firmware-nouveau.txt).
An NVIDIA 535.113.01 open-module boot is a second candidate after an isolated
kernel/module build succeeds; do not assume it will build on Void's current
Linux 7 kernel.
