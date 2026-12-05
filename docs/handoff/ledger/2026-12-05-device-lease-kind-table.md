# Device lease kind table out of the kernel (stage 3, slice 3a)

Date: 2026-12-05

## What changed

- `kernel/src/device_lease.rs` no longer holds the `Kind` table (class codes, BAR index,
  register prefix, longest view, DMA pool and slot). It is `sex_pdx::lease_kind` now, pure
  data with a host test (`cargo test -p sex-pdx --test lease_kind`). The kernel file keeps
  only what touches config space (wake to D0, force power, no-snoop, display audio).
- `boot_memory::nic_command`, `class_command` and `virtio_command` were the same checks
  three times. One `boot_memory::lease_command` does them; the caller says whether the
  subject and view length fit. `nic_command` stays as the wired NIC's entry.
- `devmgr.rs` builds every lease through one `cap(...)` helper instead of seven literals.
- `boot_memory::nic_bar0` was only called by a host test; the test defines it now.

## Behaviour

No change in what is granted or refused. `[boot.nic.command]` keeps its exact shape.
`[boot.class.command]` and `[boot.virtio.command]` now use that same shape (the kind is
still on the `[kernel.pci.class.found]` and `[kernel.cap.class.grant]` lines); no gate or
script reads those two lines.

## Size

Kernel 32,053 to 31,857 formatted code lines; budget 32,150 to 31,950.

## Why

First slice of the device move. The kernel hands out every device at BOOT, so a device
manager service cannot take over in one step. This slice makes the lease one generic
shape driven by data; the next slices move hot-plug watching and the hardware report to
a service and let later arrivals use the same lease.

## Proof

Host: kernel `cargo check`, `scripts/pci_command_host_gate.sh`,
`scripts/sexnet_service_host_gate.sh`, the Python suite and
`scripts/check_architectural_truth.py`. x17: a normal boot must still lease every device
(`[devmgr.lease]` lines unchanged) before this merges.
