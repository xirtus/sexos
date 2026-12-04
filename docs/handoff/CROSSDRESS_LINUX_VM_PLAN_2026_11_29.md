# Crossdress for Linux: any Linux program at near-native speed (plan, 2026-11-29)

Asked by Andreas (2026-11-29): "something like crossdress / linuxvm at near native speed means
anybody could use any linux program in sexos", and the same VM should be able to take the
whole RTX 3070 so NVIDIA's own driver and CUDA run PyTorch, Ollama and ComfyUI. He also asked
whether this is part of Crossdress or a new thing; this plan makes it part of Crossdress.

## 1. What it is

Crossdress becomes the one app for foreign programs, with two wardrobes on the same Drag VMs:

| | Windows programs (exists: CX1-CW5) | Linux programs (this plan) |
| --- | --- | --- |
| How | No Windows kernel. The PE runs in a Drag cell, Crossdress serves NT syscalls itself (the Wine way). | A real Linux kernel boots in a Drag VM (`crates/drag-vmm`), with its own userspace and package manager. |
| Why that way | Wine already gives the Windows API without Windows. | Any Linux program, including kernel drivers (NVIDIA, CUDA), needs a real Linux kernel. A syscall-translation layer (WSL1/gVisor style) could not run NVIDIA's driver, so it could not do GPU passthrough. |
| Shared | One launcher and "Open with", seamless windows, Home sharing, sound through Bell, the GPU handoff, consent through Collar. |

Code stays apart underneath: `crates/sex-crossdress` (Windows), `crates/drag-vmm` (the VMM),
and a new `crates/crossdress-linux` for the Linux-only parts (guest image, guest agent
protocol, virtio-fs server). The app `apps/crossdress` gains `crossdress linux ...`.

Names (fabric, per the naming rules; easy to change): the guest agent inside Linux is
**Garter** (it holds windows, clipboard, launches and file opens to SexOS). The guest image
is "Crossdress Linux".

### Relation to other work

- **Tuxedo** is not this and is not replaced by it. Tuxedo is the temporary bridge for Linux
  *driver* code inside a SexOS driver server (BRIDGE_LEDGER table 1; none exist today). The
  Linux guest is a confined guest OS behind EPT and the IOMMU, like the Windows cells. It adds
  nothing Linux-shaped to the kernel and links no compat crate into it.
- **Bridge rules.** While the RTX 3070 is passed through, NVIDIA's Linux driver in the guest
  drives our hardware. That is a bridge in spirit, so stage G1 adds a row to
  `docs/BRIDGE_LEDGER.md` ("guest passthrough") with the native replacement named: the
  NVIDIA driver thread (GSP boot, sexgpu) and the native Vulkan compute thread.
- **Native Vulkan compute** (thread "Build native Vulkan compute for the RTX 3070") is the
  long-term path: SexOS's own driver and compute for SexOS programs. Passthrough is the path
  to "CUDA today". Only one owner at a time: when the VM takes the GPU, sexgpu releases it;
  when the VM stops, the GPU goes back (G2). Both threads share the D3cold wake and the
  firmware pack.
- **Folder layout** ("Design the SexOS folder layout", decided 2026-11-29): Linux sees the
  person's `/Home/<person>` folders it was granted, mounted at `/home/<person>` (L5). Its own
  disk image lives in `~/Dresser/Crossdress/Saved/linux.img`.

## 2. Where we start (2026-11-29)

- D1/D5 kernel: `SYS_VM` 110 (ops 0-8), VMX (`kernel/src/vmx.rs`) and SVM (`kernel/src/svm.rs`).
- D2 VMM: `crates/drag-vmm` + `apps/drag`: bzImage direct boot, 16550, PIC, PIT, virtio-mmio
  blk. Only the in-tree asm test guest has run (CI, SVM under QEMU TCG). No real Linux yet.
- Gaps that stop real Linux userspace (DRAG design section 9): guest SYSCALL MSRs are not
  switched, so guest `syscall` jumps to the host's LSTAR; no interrupt-window exiting; no
  APIC, so one vCPU only.
- Gaps that stop "near native": every `VCPU_RUN` does VMXON, a full VMCS write and VMXOFF;
  every MSR access exits; no VPID (TLB flushed every entry on Intel); every exit is a round
  trip to ring 3.
- Kernel line budget: 24,588 of 24,600. Each kernel stage below names its lines and raises
  the budget with a row in DESIGN_GUARDRAILS.md. The Drag allowance approved on 2026-11-14
  (about 1,200 lines) has about 380 left; this plan needs about 600 in all.

## 3. Stages

Each stage is one PR (or a few), one ledger file in `docs/handoff/ledger/`, a gate in CI, and
an x17 receipt over the tether (OTA thread allocates the test number) before it merges, when
it touches what the x17 runs.

### Linux runs

| Stage | Delivers | Kernel | Gate |
| --- | --- | --- | --- |
| **L1** | Guest SYSCALL MSRs (STAR, LSTAR, CSTAR, SFMASK, KERNEL_GS_BASE) switched per vCPU: new op 9 `VCPU_MSRS`. SVM: the VMCB fields VMLOAD/VMSAVE swap. VMX: loaded just before entry, KERNEL_GS_BASE read back (guest SWAPGS), host values restored. drag-vmm hands guest WRMSRs of these to the kernel. Then a real Linux kernel (Alpine `vmlinuz-virt`) with a tiny initramfs reaches userspace. | ~40 | CI: `drag_gate.py --linux` boots Alpine's kernel under SVM-in-TCG and needs its `[drag.serial]` printk lines and the init's `crossdress-linux: userspace ok` line (write, getpid, a `syscall` loop). x17: same on VMX. |
| **L2** | Speed: keep VMX on and the vCPU's VMCS loaded on its core between runs (VMPTRLD only on a core change), write only changed fields, VPID, MSR bitmap (FS/GS/KERNEL_GS_BASE, TSC, syscall MSRs pass through), interrupt-window exiting, TSC offsetting. SVM: keep the VMCB per vCPU, clean bits, no flush on the same ASID. | ~250 | Bench in `apps/bench` style: exits per second, `getpid` loop and a kernel build in the guest vs bare metal; target within 5% on CPU-bound work. |
| **L3** | SMP guest: x2APIC + TSC-deadline timer and IOAPIC emulated in drag-vmm, ACPI tables (RSDP, XSDT, MADT, FADT, DSDT stub) generated by Drag, one program worker per vCPU, PCI host bridge (ECAM) for virtio-pci and passthrough. Kernel: interrupt injection to a vCPU running on another core (kick by IPI). | ~60 | Guest sees N CPUs; `nproc`, a parallel build scales. |
| **L4** | Devices: virtio-net through SexNet (NAT, port forwards), virtio-blk on a volume or disk image (multi-queue later), virtio-rng, virtio-console, vsock for Garter. Guest image: Debian or Alpine root on `linux.img`, made on first use, so `apt`/`apk` gives any program. | 0 | Guest `apk add`/`apt install` from the network; disk survives reboot. |
| **L5** | Home sharing: virtio-fs server in Crossdress (FUSE protocol over virtqueues) backed by the person's Files grants; the picked folders appear at `/home/<person>`; DAX window later for speed. Opening a Linux file from Loom and a SexOS file from Linux both work. | 0 | Gate: guest writes a file in a shared folder, SexOS reads it back, and the reverse. |
| **L6** | Windows: first virtio-gpu 2D, the whole Linux desktop in one SexOS window, with virtio-input. Then seamless: Garter is a small Wayland compositor in the guest (sommelier style); each Linux window's buffer comes over virtio-gpu (cross-domain context / shared memory) and becomes its own SexOS window with our title bar, so Linux apps sit in Tatami beside native ones. X11 apps through Xwayland. Clipboard and drag and drop through Garter. | 0 | Screenshot gate: a Linux GTK window is a SexOS window. |
| **L7** | Sound: virtio-snd into Bell (playback and capture, so mics reach Linux), PipeWire in the guest image. | 0 | Gate: tone from the guest reaches Bell's mix; mic samples reach the guest. |

### The RTX 3070 in the VM

| Stage | Delivers | Kernel | Gate |
| --- | --- | --- | --- |
| **G1** | Device passthrough mechanism. A device leased to Crossdress (syscall 86/90 lease) can be put into its VM: its BARs mapped into the EPT/NPT at guest-physical addresses (uncached, write-combining for the frame buffer BAR), and its IOMMU domain switched to the VM's guest-physical map (guest RAM lent at GPA = IOVA), so the GPU's DMA reaches only guest memory. MSI/MSI-X: the device's vectors stay host vectors (interrupt remapping), each one wakes Crossdress, which injects the guest's vector; posted interrupts later. Config space emulated by drag-vmm (BARs, MSI capability, PCIe capability filtered; the rest passed through the kernel's filtered config window). BRIDGE_LEDGER row. | ~250 | QEMU: pass an emulated `edu` or a NVMe device into the guest under `intel-iommu`, guest driver probes it and DMA works; a DMA outside guest RAM faults in the IOMMU. |
| **G2** | GPU handoff: sexacpi powers the RTX 3070 from D3cold (`_PR3`/`_ON`, `dgpu::power_on` restores headers), sexgpu releases it, Crossdress takes the lease; on VM stop, function-level/secondary-bus reset, back to D3cold. Laptop VBIOS: the GPU has no ROM BAR, so Drag puts the VBIOS (read through sexacpi `_ROM`) into the guest's ACPI as `_ROM`, as NVIDIA's driver expects on laptops. The HDA function (10de:228b) goes along. | ~0 (sexacpi, sexgpu, Crossdress) | x17: `crossdress linux gpu` logs the wake, the lease and the hand-back; GPU back in D3cold after. |
| **G3** | Guest side: Crossdress Linux image gains NVIDIA's open kernel modules (MIT/GPL dual) + GSP firmware + CUDA user libraries, installed from NVIDIA's repo inside the guest. | 0 | x17 receipts: `nvidia-smi`, a CUDA sample, `torch.cuda.is_available()` and a matmul, `ollama run`, a ComfyUI render. |
| **G4** | Speed for GPU work: 2 MiB guest pages (EPT large pages), pinned guest RAM, vCPUs on P-cores, posted interrupts. | ~50 | Ollama tokens/s and a PyTorch benchmark within 5% of Linux on the same x17. |

The GPU work only needs L1 + L3 (PCI and APIC) + L4 disk/net, so G1 can start in parallel with
L4-L7.

## 4. Order

1. L1 now (smallest kernel change, unlocks everything; proves on CI and then on the x17).
2. L2 and L3 next (speed and SMP), then G1 and L4 in parallel, G2-G3 on the x17, then
   L5-L7 and G4.

## 5. Risks

- Laptop GPU passthrough: the RTX 3070 Laptop has no ROM BAR and sits behind Optimus; the
  driver reads the VBIOS through ACPI `_ROM` and may call `_DSM` methods. Drag must provide
  them from the host's ACPI (through sexacpi). If NVIDIA's driver refuses a virtual platform,
  we hide the hypervisor bit for that VM.
- IOMMU group: the GPU and its HDA function share a group; both go to the VM together.
- Interrupt remapping is not in the kernel yet (iommu-dma-domains follow-ups); G1 needs it so
  a guest-programmed MSI cannot hit host vectors.
- Speed numbers can only be measured on the x17; CI (SVM in TCG) proves correctness only.
