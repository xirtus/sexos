# Wave 37 Lane 8 (W37-L8) Handoff Ledger — Reproducible QEMU/OVMF Boot Profile Matrix Generator & Serial Log Harness

- **Date:** 2026-12-03
- **Wave / Lane:** Wave 37 / Lane 8 (`W37-L8`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Branch:** `next-wave/w37-l8-qemu-boot-profile-matrix`
- **Base Commit:** `80ae4407f` (Wave 36 integrated)

## Deliverables

1. **`scripts/qemu_boot_matrix.py`** — Reproducible QEMU/OVMF Boot Profile Matrix Generator & Serial Log Harness:
   - Defines 4 deterministic `BootProfile` specifications aligned with SexOS QEMU/OVMF conventions (`q35`, `max,+pku,+rdseed`, `nec-usb-xhci`, `usb-tablet`, `if=pflash` UEFI firmware, `-serial stdio`, `-no-reboot`):
     1. **`x86_64-uefi-live`**: Q35 + OVMF + VirtIO-GPU (`virtio-gpu-pci`) + VirtIO-Net (`virtio-net-pci`) + read-only VirtIO-Blk Live-USB + serial stdio (`-no-reboot`).
     2. **`x86_64-uefi-ab-hotswap`**: Q35 + OVMF + dual A/B `hotswap` VirtIO-Blk drives (`slot_a` / `slot_b`) + `i6300esb` watchdog (`-watchdog-action reset`) for rollback and `Reboot` testing.
     3. **`x86_64-virtio-gpu-240hz`**: Q35 + OVMF + VirtIO-GPU-GL (`virtio-gpu-gl-pci,xres=2560,yres=1440`) + VirtIO-Sound (`virtio-sound-pci`) + 4 vCPU / 4 GiB RAM (`4096M`) desktop studio profile.
     4. **`aarch64-virt-uefi`**: ARM64 `virt` + GICv3 (`virt,gic-version=3`) + `cortex-a72` + `AAVMF_CODE.fd` + VirtIO-MMIO/PCI profile (`qemu-xhci`, `virtio-gpu-pci`, `virtio-net-pci`, `virtio-blk-pci`) for Wave 38 ARM64 bring-up.
   - Deterministic QEMU argv generator (`build_qemu_argv`) with cross-platform accelerator selection (`select_accelerator`: `hvf` / `kvm` / `tcg`, with `auto` matching host architecture & hypervisor availability) and clean host OVMF/AAVMF firmware discovery (`discover_firmware` supporting env overrides, Homebrew/Linux distro search paths, and canonical fallback).
   - Serial boot log verifier (`verify_serial_log` / `verify_serial_log_text`) checking required readiness markers (`[boot.self_wait.sealed]`, `silk-shell ready` / `[silk-shell.ready]`), zero fatal faults (`KERNEL PANIC`, `DOUBLE FAULT`, `TRIPLE FAULT`, `KERNEL PAGE FAULT`, `GP FAULT`, `panicked at`), and timeout / incomplete-boot detection.
   - CLI modes: `--list` (with optional `--json`), `--profile <name> --print-cmd`, and `--verify-serial-log <path>`.

2. **`scripts/tests/test_qemu_boot_matrix.py`**:
   - 12 thorough `unittest` test cases covering all 4 boot profiles' deterministic argv generation, `hvf`/`kvm`/`tcg`/`auto` accelerator selection, OVMF/AAVMF firmware discovery and fallback, serial log PASS and PANIC/DOUBLE FAULT/TRIPLE FAULT/timeout FAIL detection, and CLI `--list`, `--print-cmd`, and `--verify-serial-log`.

3. **`docs/handoff/ledger/2026-12-03-w37-l8-qemu-boot-profile-matrix.md`** (this ledger).

## Verification

Command:
```sh
python3 -m unittest -v scripts/tests/test_qemu_boot_matrix.py
```

Result:
- **Tests:** `12 passed; 0 failed; 0 skipped` (`OK` in `0.002s`)
- **CLI Smoke Check:** `--list` and `--profile x86_64-uefi-ab-hotswap --print-cmd` succeeded and auto-discovered `/opt/homebrew/share/qemu/edk2-x86_64-code.fd`.
