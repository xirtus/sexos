# SexOS `aarch64` Bring-Up & Multi-Architecture Porting Guide

This guide documents the official **`aarch64-sex.json`** custom Rust bare-metal target specification, ARMv8-A boot flow, 4-level W^X virtual memory map, GICv3 / Generic Timer configuration, VirtIO 1.2 MMIO/PCIe transport, and reproducible QEMU `aarch64-virt-uefi` bring-up workflow for SexOS.

Supported `aarch64` targets:
- **Apple Silicon VMs** (macOS Hypervisor.framework / `hvf`, `CNTFRQ_EL0 = 24 MHz`)
- **QEMU `virt`** (`virt,gic-version=3`, `cortex-a72` TCG or `host` HVF/KVM, `CNTFRQ_EL0 = 62.5 MHz` under TCG)
- **Qualcomm Snapdragon X** (ARMv8.2+ UEFI laptops)
- **Raspberry Pi 5** (BCM2712 Cortex-A76 + EDK2/UEFI firmware)

---

## 1. Custom Rust Target Specification (`aarch64-sex.json`)

SexOS ships [`aarch64-sex.json`](../aarch64-sex.json) alongside [`x86_64-sex.json`](../x86_64-sex.json) so kernel builds remain deterministic, freestanding, and soft-float safe across all hosts.

| Field | `x86_64-sex.json` | `aarch64-sex.json` | Rationale |
| :--- | :--- | :--- | :--- |
| `arch` | `"x86_64"` | `"aarch64"` | Target CPU architecture |
| `llvm-target` | `"x86_64-unknown-none"` | `"aarch64-unknown-none"` | Freestanding bare-metal ELF target |
| `os` / `abi` | `"none"` / `""` | `"none"` / `"softfloat"` | Matches `rustc-abi: "softfloat"` on AArch64 |
| `rustc-abi` | `"softfloat"` | `"softfloat"` | Prevents FP/SIMD register clobbering in EL1 trap handlers |
| `features` | `"-mmx,-sse,-sse2,+soft-float"` | `"+strict-align,-neon,-fp-armv8"` | Disables NEON/FP registers in kernel space; enforces strict alignment before MMU init |
| `linker-flavor` / `linker` | `"ld.lld"` / `"rust-lld"` | `"gnu-lld"` / `"rust-lld"` | GNU-compatible LLD driver for AArch64 linker scripts |
| `disable-redzone` | `true` | `true` | Prevents stack corruption on asynchronous exceptions |
| `panic-strategy` | `"abort"` | `"abort"` | No unwinding runtime in microkernel |
| `code-model` | `"kernel"` | `"small"` | Standard AArch64 PC-relative addressing within 4 GiB kernel image |
| `max-atomic-width` | *(default 64)* | `128` | Enables lock-free 128-bit `CASP` / `LDXP`/`STXP` capability descriptors |

### Validating & Cross-Compiling

```sh
# 1. Validate JSON syntax
python3 -m json.tool aarch64-sex.json > /dev/null

# 2. Verify rustc accepts the target specification
rustc --print cfg --target ./aarch64-sex.json -Z unstable-options

# 3. Cross-compile a freestanding kernel crate with build-std
cargo +nightly build \
  -Z build-std=core,alloc \
  -Z build-std-features=compiler-builtins-mem \
  --target aarch64-sex.json
```

---

## 2. ARM64 Boot Flow

SexOS boots at `EL1` (dropping cleanly from `EL2` if entered via a hypervisor or firmware stub) through a linear, deterministic bring-up pipeline before launching userspace servers:

```mermaid
flowchart TD
    UEFI["UEFI / AAVMF Firmware (AAVMF_CODE.fd)"]
    FDT["FDT / DTB Parser (EFI Config Table or x0)"]
    MMU["ARMv8-A 4-Level W^X MMU (TTBR0_EL1 / TTBR1_EL1 + MAIR_EL1)"]
    GIC["GICv3 (GICD/GICR) & Generic Timer (CNTFRQ_EL0 / INTID 30)"]
    VIRTIO["VirtIO 1.2 MMIO & PCIe Transport (Blk / Net / GPU / xHCI)"]
    KERNEL["SexOS Microkernel & Userspace Servers (Collar, Silk Shell, Patchwork)"]

    UEFI --> FDT
    FDT --> MMU
    MMU --> GIC
    GIC --> VIRTIO
    VIRTIO --> KERNEL
```

### Boot Stage Handoff Contracts

1. **UEFI / AAVMF**: Loads the SexOS AArch64 EFI loader (`BOOTAA64.EFI`), queries the UEFI memory map, locates the Flattened Device Tree (DTB) via `EFI_DTB_TABLE_GUID`, and calls `ExitBootServices`.
2. **FDT / DTB Parser**: Parses `/memory`, `/cpus` (MPIDR topology for SMP), `/intc` (GICv3 `GICD` and `GICR` base addresses), `/timer` (PPI INTIDs), `/pl011` (early serial console), and `/virtio_mmio` or `/pcie` ranges.
3. **ARMv8-A 4-Level W^X MMU**: Programs `MAIR_EL1`, `TCR_EL1`, `TTBR0_EL1`, and `TTBR1_EL1`, enables `SCTLR_EL1.{M, C, I, WXN}`, jumps to the higher-half kernel virtual address, and tears down the temporary identity map.
4. **GICv3 & Generic Timer**: Initializes Distributor (`GICD`), per-core Redistributor (`GICR`), and system-register CPU interface (`ICC_*_EL1`), then arms the EL1 physical timer (`INTID 30`) scaled by `CNTFRQ_EL0`.
5. **VirtIO 1.2 MMIO / PCIe**: Negotiates `VIRTIO_F_VERSION_1` with explicit `dmb ishst` / `dsb sy` barriers for weakly-ordered ARMv8 memory semantics, bringing up storage, networking, GPU framebuffer, and USB HID input.
6. **SexOS Microkernel & Servers**: Seals `[boot.self_wait.sealed]`, mounts the capability root, starts `Collar`, `Patchwork`, and `Silk Shell`, and emits `silk-shell ready` on serial.

---

## 3. ARMv8-A 4-Level Virtual Memory Map & W^X Policy

SexOS uses the **4 KiB translation granule** (`TG0 = 0b00`, `TG1 = 0b10`) with **48-bit virtual addresses** (`T0SZ = 16`, `T1SZ = 16`, 4 table levels: L0 -> L1 -> L2 -> L3).

### Address Space Split (`TTBR0_EL1` vs `TTBR1_EL1`)

| Region | Virtual Address Range | Translation Table | `MAIR_EL1` Attr | Permissions & Execute Policy |
| :--- | :--- | :--- | :--- | :--- |
| **User Space (ASID-tagged servers & apps)** | `0x0000_0000_0000_0000` – `0x0000_FFFF_FFFF_FFFF` | `TTBR0_EL1` | `Normal-WB` (`Idx 0`) | `EL0` W^X (`RO+X` or `RW+UXN`); **automatic `PXN = 1`** on every user leaf |
| **Non-Canonical Hole** | `0x0001_0000_0000_0000` – `0xFFFE_FFFF_FFFF_FFFF` | *(Unmapped)* | — | Triggers immediate Translation Fault |
| **Direct Physical RAM Window (HHDM)** | `0xFFFF_8000_0000_0000` – `0xFFFF_BFFF_FFFF_FFFF` | `TTBR1_EL1` | `Normal-WB` (`Idx 0`) | `EL1 RW`, `PXN = 1`, `UXN = 1` |
| **Device MMIO Aperture (GICv3, PL011, VirtIO, ECAM)** | `0xFFFF_C000_0000_0000` – `0xFFFF_DFFF_FFFF_FFFF` | `TTBR1_EL1` | `Device-nGnRnE` (`Idx 1`) | `EL1 RW`, `PXN = 1`, `UXN = 1`, `SH = 0b00` |
| **Kernel Heap & Guarded Per-CPU Stacks** | `0xFFFF_E000_0000_0000` – `0xFFFF_FFFF_7FFF_FFFF` | `TTBR1_EL1` | `Normal-WB` (`Idx 0`) | `EL1 RW`, `PXN = 1`, `UXN = 1` (+ unmapped 4 KiB guard pages) |
| **Higher-Half Kernel ELF (`.text` / `.rodata` / `.data`)** | `0xFFFF_FFFF_8000_0000` – `0xFFFF_FFFF_FFFF_FFFF` | `TTBR1_EL1` | `Normal-WB` (`Idx 0`) | `.text`: `RO + X (UXN=1)` · `.rodata`: `RO + PXN + UXN` · `.data/.bss`: `RW + PXN + UXN` |

### `MAIR_EL1` Memory Attribute Indirection Register

| Index | `MAIR_EL1` Byte | Memory Type | Usage |
| :--- | :--- | :--- | :--- |
| `AttrIdx 0` | `0xFF` | **Normal-WB** (Inner/Outer Write-Back, Non-Transient, RW-Allocate) | Kernel code/data, user RAM, page tables, HHDM |
| `AttrIdx 1` | `0x00` | **Device-nGnRnE** (non-Gathering, non-Reordering, no Early Write Ack) | GICv3 `GICD`/`GICR`, PL011 UART, VirtIO 1.2 MMIO, PCIe ECAM |
| `AttrIdx 2` | `0x44` | **Normal-NC** (Inner/Outer Non-Cacheable) | Non-coherent DMA rings (e.g., Raspberry Pi 5 peripherals without `dma-coherent`) |

### Strict W^X & Automatic `PXN` Invariants

1. **Software Enforcement**: The page-table mapper rejects any request that sets both writable (`AP[2] == 0`) and executable (`PXN == 0` or `UXN == 0`).
2. **Automatic `PXN`**: Any descriptor with `AP[1] == 1` (EL0-accessible) or `AP[2] == 0` (writable) unconditionally sets `PXN = 1`, guaranteeing EL1 can never execute user memory or writable kernel memory.
3. **Hardware Backstop**: `SCTLR_EL1.WXN = 1` is latched immediately after the kernel switches to its higher-half mappings, forcing the MMU to treat every writable page as non-executable in hardware.
4. **PAN & TLB Shootdown**: When ARMv8.1-PAN is present (`ID_AA64MMFR1_EL1.PAN != 0`), `SCTLR_EL1.SPAN = 0` keeps Privileged Access Never enabled across traps. Page-table updates execute `DSB ISHST` -> `TLBI VAE1IS` -> `DSB ISH` -> `ISB`.

---

## 4. GICv3 Interrupt Routing & ARM Generic Timer

### GICv3 INTID Allocation

SexOS targets **GICv3** using the system-register CPU interface (`ICC_SRE_EL1.SRE = 1`), avoiding legacy MMIO `GICC` traps on virtualized hosts:

| INTID Range | Type | Scope | SexOS Usage |
| :--- | :--- | :--- | :--- |
| **`0..15`** | **SGI** (Software Generated Interrupt) | Per-core (sent via `ICC_SGI1R_EL1`) | Cross-core IPIs: scheduler wake, TLB shootdown, halt/panic broadcast |
| **`16..31`** | **PPI** (Private Peripheral Interrupt) | Per-core (configured in `GICR`) | **`INTID 30`**: EL1 Non-Secure Physical Timer (`CNTP`); `INTID 27`: Virtual Timer (`CNTV`); `INTID 25`: GIC Maintenance |
| **`32..1019`** | **SPI** (Shared Peripheral Interrupt) | System-wide (routed in `GICD_IROUTER<n>`) | PL011 UART (QEMU `virt` SPI `33`), VirtIO 1.2 MMIO slots (`48..79`), PCIe INTx / ITS MSI-X, platform peripherals |
| **`1020..1023`** | Reserved / Spurious | — | `1023` indicates spurious interrupt from `ICC_IAR1_EL1` (return without `ICC_EOIR1_EL1`) |

### Generic Timer (`CNTFRQ_EL0`) & Soft-Float Tick Math

The ARM Generic Timer frequency is **platform-defined** and must always be read dynamically from `CNTFRQ_EL0` during early boot:

| Platform / Hypervisor | Typical `CNTFRQ_EL0` | Ticks per 1 ms |
| :--- | :--- | :--- |
| **Apple Silicon VMs (HVF)** | **24 MHz** (`24_000_000` Hz) | `24_000` |
| **QEMU `virt` (TCG `cortex-a72`)** | **62.5 MHz** (`62_500_000` Hz) | `62_500` |
| **Raspberry Pi 5 (BCM2712)** | **54 MHz** (`54_000_000` Hz) | `54_000` |
| **Qualcomm Snapdragon X** | **19.2 MHz** (`19_200_000` Hz) | `19_200` |

Because `aarch64-sex.json` disables hardware floating point (`-neon,-fp-armv8`), all deadline conversions use exact 128-bit integer arithmetic:

```rust
#[inline]
pub const fn ns_to_cnt_ticks(ns: u64, cntfrq_hz: u64) -> u64 {
    ((ns as u128 * cntfrq_hz as u128) / 1_000_000_000u128) as u64
}
```

To arm the EL1 physical timer (`INTID 30`):
1. Write the delta ticks to `CNTP_TVAL_EL0` (or absolute compare value to `CNTP_CVAL_EL0`).
2. Enable the timer and unmask its interrupt by writing `CNTP_CTL_EL0 = 0b01` (`ENABLE = 1`, `IMASK = 0`).
3. Ensure `INTID 30` is enabled in the core's Redistributor (`GICR_ISENABLER0 |= 1 << 30`) and `DAIF.I` is cleared.

---

## 5. VirtIO 1.2 MMIO & PCIe Transport Notes

- **VirtIO 1.2 MMIO**: Discovered from FDT nodes matching `compatible = "virtio,mmio"`. Verify `MagicValue == 0x7472_6976` (`"virt"`) and `Version == 2` (modern VirtIO 1.2), mapped through the `Device-nGnRnE` aperture.
- **VirtIO-PCI (`virtio-gpu-pci`, `virtio-net-pci`, `virtio-blk-pci`)**: Used by the `aarch64-virt-uefi` QEMU profile alongside `qemu-xhci` + `usb-tablet`.
- **Weak Memory Ordering**: Unlike x86-64 TSO, ARMv8-A requires explicit barriers around VirtIO ring handoffs:
  - `dmb ishst` after writing descriptors and before updating `avail.idx`.
  - `dsb sy` before writing the MMIO/PCI queue doorbell register.
  - `dmb ishld` after observing an updated `used.idx` before reading completed buffer contents.

---

## 6. QEMU `aarch64-virt-uefi` Bring-Up Workflow

SexOS provides a deterministic `aarch64-virt-uefi` profile in [`scripts/qemu_boot_matrix.py`](../scripts/qemu_boot_matrix.py) (`virt,gic-version=3`, `4` vCPUs, `2048M` RAM, `AAVMF_CODE.fd`, `virtio-gpu-pci`, `virtio-net-pci`, `virtio-blk-pci`, `qemu-xhci`, `usb-tablet`, `-serial stdio`, `-no-reboot`).

### Print the Deterministic QEMU Command

```sh
python3 scripts/qemu_boot_matrix.py --profile aarch64-virt-uefi --print-cmd
```

On an **Apple Silicon macOS host** (`--accel auto` selects `hvf` and `-cpu host`, auto-discovering Homebrew's `edk2-aarch64-code.fd`):

```sh
qemu-system-aarch64 -M virt,gic-version=3 -accel hvf -cpu host -smp 4 -m 2048M \
  -drive if=pflash,format=raw,readonly=on,file=/opt/homebrew/share/qemu/edk2-aarch64-code.fd \
  -vga none -device virtio-gpu-pci \
  -netdev user,id=net0 -device virtio-net-pci,netdev=net0 \
  -device qemu-xhci,id=xhci -device usb-tablet,bus=xhci.0 \
  -drive if=none,id=rootdisk,file=dist/sexos-aarch64.img,format=raw \
  -device virtio-blk-pci,drive=rootdisk,serial=sexos-root,bootindex=1 \
  -serial stdio -display none -no-reboot
```

On an **x86_64 host** (or when forcing software emulation with `--accel tcg`), the matrix automatically switches to `-accel tcg,thread=multi -cpu cortex-a72`:

```sh
python3 scripts/qemu_boot_matrix.py --profile aarch64-virt-uefi --accel tcg --print-cmd
```

### Automated Serial Log Verification

Capture serial output and verify SexOS readiness markers (`[boot.self_wait.sealed]`, `silk-shell ready`) with zero fatal faults:

```sh
python3 scripts/qemu_boot_matrix.py \
  --profile aarch64-virt-uefi \
  --serial-log /tmp/sexos-aarch64-serial.log \
  --print-cmd

python3 scripts/qemu_boot_matrix.py --verify-serial-log /tmp/sexos-aarch64-serial.log
```

---

## 7. Multi-Architecture Porting Contract

All higher-level SexOS security, update, and UI contracts remain strictly architecture-agnostic across `x86_64` and `aarch64`:

- **Capability Rights (`Collar`)**: Userspace servers never run with ambient superuser privilege; scoped capabilities are explicitly **`graft`**ed and **`prune`**d through the microkernel capability table.
- **Atomic A/B Updates (`Patchwork`)**: System updates stage onto the inactive partition and activate via **`hotswap`** and **`Reboot`** with watchdog-backed automatic rollback on boot failure.
- **HAL Isolation Boundary**: Only five kernel submodules differ between `x86_64` and `aarch64`:
  1. Early boot & exception vector table (`VBAR_EL1` vs IDT/GDT).
  2. 4-level MMU & TLB shootdown (`TTBR0/1_EL1` + `MAIR_EL1` vs `CR3`).
  3. Interrupt controller (`GICv3` vs `x2APIC` / `IOAPIC`).
  4. Timer & monotonic clock (`CNTFRQ_EL0` / `CNTPCT_EL0` vs `TSC` / `LAPIC` timer).
  5. Context switch & userspace trap frame (`ELR_EL1`, `SPSR_EL1`, `x0..x30` vs `IRETQ` frame).
