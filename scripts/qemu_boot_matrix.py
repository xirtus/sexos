#!/usr/bin/env python3
"""Reproducible QEMU/OVMF Boot Profile Matrix Generator & Serial Log Harness.

Defines 4 deterministic SexOS QEMU boot profiles:
  1. x86_64-uefi-live        — Q35 + OVMF + VirtIO-GPU + VirtIO-Net + VirtIO-Blk Live-USB + serial stdio (-no-reboot)
  2. x86_64-uefi-ab-hotswap  — Q35 + OVMF + dual A/B hotswap disk + i6300esb watchdog for rollback/Reboot testing
  3. x86_64-virtio-gpu-240hz — Q35 + OVMF + VirtIO-GPU-GL + VirtIO-Sound + 4 vCPU / 4 GiB RAM desktop studio profile
  4. aarch64-virt-uefi       — ARM64 virt + GICv3 + cortex-a72 + AAVMF_CODE.fd + VirtIO-PCI/MMIO for Wave 38 bring-up

Provides:
  - Deterministic QEMU argv generation across architectures and accelerators (hvf / kvm / tcg).
  - Clean host discovery of OVMF_CODE.fd / AAVMF_CODE.fd firmware images.
  - Serial boot log verification against readiness markers ([boot.self_wait.sealed], silk-shell ready)
    and fatal fault detection (KERNEL PANIC, DOUBLE FAULT, TRIPLE FAULT, timeout).
  - CLI modes: --list, --profile <name> --print-cmd, and --verify-serial-log <path>.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass, field
import json
import os
from pathlib import Path
import platform
import re
import shlex
import sys
from typing import Mapping, Sequence


REQUIRED_READINESS_MARKERS: tuple[tuple[str, str], ...] = (
    ("[boot.self_wait.sealed]", r"\[boot\.self_wait\.sealed\]"),
    ("silk-shell ready", r"(?:\[silk-shell\.ready\]|silk-shell\s+ready)"),
)

FATAL_FAULT_PATTERNS: tuple[tuple[str, str], ...] = (
    ("KERNEL PANIC", r"KERNEL\s+PANIC"),
    ("DOUBLE FAULT", r"DOUBLE\s+FAULT"),
    ("TRIPLE FAULT", r"TRIPLE\s+FAULT"),
    ("KERNEL PAGE FAULT", r"KERNEL\s+PAGE\s+FAULT"),
    ("GP FAULT", r"GP\s+FAULT"),
    ("panicked at", r"panicked\s+at"),
)

TIMEOUT_PATTERNS: tuple[str, ...] = (
    r"\[qemu\.timeout\]",
    r"BOOT\s+TIMEOUT",
    r"TimeoutError",
)

DEFAULT_OVMF_SEARCH_PATHS: tuple[Path, ...] = (
    Path("/opt/homebrew/share/qemu/edk2-x86_64-code.fd"),
    Path("/usr/local/share/qemu/edk2-x86_64-code.fd"),
    Path("/usr/share/OVMF/OVMF_CODE.fd"),
    Path("/usr/share/OVMF/OVMF_CODE_4M.fd"),
    Path("/usr/share/edk2/ovmf/OVMF_CODE.fd"),
    Path("/usr/share/edk2-ovmf/x64/OVMF_CODE.fd"),
    Path("/usr/share/qemu/OVMF.fd"),
)

DEFAULT_AAVMF_SEARCH_PATHS: tuple[Path, ...] = (
    Path("/opt/homebrew/share/qemu/edk2-aarch64-code.fd"),
    Path("/usr/local/share/qemu/edk2-aarch64-code.fd"),
    Path("/usr/share/AAVMF/AAVMF_CODE.fd"),
    Path("/usr/share/edk2/aarch64/QEMU_EFI.fd"),
    Path("/usr/share/qemu-efi-aarch64/QEMU_EFI.fd"),
    Path("/usr/share/edk2-armvirt/aarch64/QEMU_EFI.fd"),
)

VALID_ACCELS: tuple[str, ...] = ("auto", "hvf", "kvm", "tcg")


@dataclass(frozen=True)
class BootProfile:
    """Deterministic QEMU/UEFI boot profile specification."""

    name: str
    arch: str
    qemu_binary: str
    machine: str
    cpu_tcg: str
    cpu_accel: str
    smp: int
    memory_mib: int
    firmware_default: str
    display_default: str
    no_reboot: bool
    dual_ab_hotswap: bool
    watchdog_device: str | None
    gpu_device: str
    enable_audio: bool
    enable_net: bool
    usb_controller: str
    live_usb_readonly: bool
    description: str
    extra_devices: tuple[str, ...] = field(default_factory=tuple)

    def to_dict(self) -> dict[str, object]:
        return {
            "name": self.name,
            "arch": self.arch,
            "qemu_binary": self.qemu_binary,
            "machine": self.machine,
            "cpu_tcg": self.cpu_tcg,
            "cpu_accel": self.cpu_accel,
            "smp": self.smp,
            "memory_mib": self.memory_mib,
            "firmware_default": self.firmware_default,
            "display_default": self.display_default,
            "no_reboot": self.no_reboot,
            "dual_ab_hotswap": self.dual_ab_hotswap,
            "watchdog_device": self.watchdog_device,
            "gpu_device": self.gpu_device,
            "enable_audio": self.enable_audio,
            "enable_net": self.enable_net,
            "usb_controller": self.usb_controller,
            "live_usb_readonly": self.live_usb_readonly,
            "description": self.description,
        }


BOOT_PROFILES: dict[str, BootProfile] = {
    "x86_64-uefi-live": BootProfile(
        name="x86_64-uefi-live",
        arch="x86_64",
        qemu_binary="qemu-system-x86_64",
        machine="q35",
        cpu_tcg="max,+pku,+rdseed",
        cpu_accel="host",
        smp=2,
        memory_mib=1024,
        firmware_default="OVMF_CODE.fd",
        display_default="none",
        no_reboot=True,
        dual_ab_hotswap=False,
        watchdog_device=None,
        gpu_device="virtio-gpu-pci",
        enable_audio=False,
        enable_net=True,
        usb_controller="nec-usb-xhci",
        live_usb_readonly=True,
        description=(
            "Q35 + OVMF + VirtIO-GPU + VirtIO-Net + VirtIO-Blk Live-USB + serial stdio (-no-reboot)"
        ),
    ),
    "x86_64-uefi-ab-hotswap": BootProfile(
        name="x86_64-uefi-ab-hotswap",
        arch="x86_64",
        qemu_binary="qemu-system-x86_64",
        machine="q35",
        cpu_tcg="max,+pku,+rdseed",
        cpu_accel="host",
        smp=2,
        memory_mib=1024,
        firmware_default="OVMF_CODE.fd",
        display_default="none",
        no_reboot=True,
        dual_ab_hotswap=True,
        watchdog_device="i6300esb",
        gpu_device="virtio-gpu-pci",
        enable_audio=False,
        enable_net=True,
        usb_controller="nec-usb-xhci",
        live_usb_readonly=False,
        description=(
            "Q35 + OVMF + dual A/B hotswap disk + i6300esb watchdog for rollback and Reboot testing"
        ),
    ),
    "x86_64-virtio-gpu-240hz": BootProfile(
        name="x86_64-virtio-gpu-240hz",
        arch="x86_64",
        qemu_binary="qemu-system-x86_64",
        machine="q35",
        cpu_tcg="max,+pku,+rdseed",
        cpu_accel="host",
        smp=4,
        memory_mib=4096,
        firmware_default="OVMF_CODE.fd",
        display_default="none",
        no_reboot=True,
        dual_ab_hotswap=False,
        watchdog_device=None,
        gpu_device="virtio-gpu-gl-pci,xres=2560,yres=1440",
        enable_audio=True,
        enable_net=True,
        usb_controller="nec-usb-xhci",
        live_usb_readonly=False,
        description=(
            "Q35 + OVMF + VirtIO-GPU-GL + VirtIO-Sound + 4 vCPU / 4 GiB RAM desktop studio profile"
        ),
    ),
    "aarch64-virt-uefi": BootProfile(
        name="aarch64-virt-uefi",
        arch="aarch64",
        qemu_binary="qemu-system-aarch64",
        machine="virt,gic-version=3",
        cpu_tcg="cortex-a72",
        cpu_accel="host",
        smp=4,
        memory_mib=2048,
        firmware_default="AAVMF_CODE.fd",
        display_default="none",
        no_reboot=True,
        dual_ab_hotswap=False,
        watchdog_device=None,
        gpu_device="virtio-gpu-pci",
        enable_audio=False,
        enable_net=True,
        usb_controller="qemu-xhci",
        live_usb_readonly=False,
        description=(
            "ARM64 virt + GICv3 + cortex-a72 + AAVMF_CODE.fd + VirtIO-MMIO/PCI profile for Wave 38 ARM64 bring-up"
        ),
    ),
}


def normalize_arch(raw_arch: str) -> str:
    """Normalize host/target CPU architecture names to x86_64 or aarch64."""
    lowered = raw_arch.strip().lower()
    if lowered in ("x86_64", "amd64", "x64"):
        return "x86_64"
    if lowered in ("aarch64", "arm64"):
        return "aarch64"
    return lowered


def get_profile(name: str) -> BootProfile:
    """Look up a boot profile by canonical name."""
    if name not in BOOT_PROFILES:
        available = ", ".join(BOOT_PROFILES.keys())
        raise KeyError(f"Unknown boot profile {name!r}. Available profiles: {available}")
    return BOOT_PROFILES[name]


def list_profiles() -> list[BootProfile]:
    """Return all registered boot profiles in deterministic order."""
    return list(BOOT_PROFILES.values())


def _default_kvm_available() -> bool:
    return os.access("/dev/kvm", os.R_OK | os.W_OK)


def _default_hvf_available(host_os: str) -> bool:
    return host_os == "darwin"


def select_accelerator(
    target_arch: str,
    requested: str = "auto",
    *,
    host_os: str | None = None,
    host_arch: str | None = None,
    kvm_available: bool | None = None,
    hvf_available: bool | None = None,
) -> str:
    """Select the QEMU accelerator (hvf, kvm, or tcg) deterministically.

    When requested == 'auto', hardware acceleration is selected only when the host
    architecture matches the target architecture and the host hypervisor is available.
    """
    req = requested.strip().lower()
    if req not in VALID_ACCELS:
        raise ValueError(f"Unsupported accelerator {requested!r}; expected one of {VALID_ACCELS}")
    if req != "auto":
        return req

    resolved_os = (host_os if host_os is not None else sys.platform).strip().lower()
    resolved_host_arch = normalize_arch(host_arch if host_arch is not None else platform.machine())
    resolved_target_arch = normalize_arch(target_arch)

    if resolved_host_arch != resolved_target_arch:
        return "tcg"

    if resolved_os == "darwin":
        use_hvf = _default_hvf_available(resolved_os) if hvf_available is None else hvf_available
        return "hvf" if use_hvf else "tcg"

    if resolved_os.startswith("linux"):
        use_kvm = _default_kvm_available() if kvm_available is None else kvm_available
        return "kvm" if use_kvm else "tcg"

    return "tcg"


def discover_firmware(
    arch: str,
    *,
    search_paths: Sequence[Path] | None = None,
    env: Mapping[str, str] | None = None,
) -> Path | None:
    """Discover host OVMF (x86_64) or AAVMF (aarch64) firmware code image."""
    norm_arch = normalize_arch(arch)
    environ = os.environ if env is None else env

    env_keys = (
        ("SEXOS_OVMF_CODE", "SEXOS_QEMU_FIRMWARE", "SEXOS_GATE_FIRMWARE")
        if norm_arch == "x86_64"
        else ("SEXOS_AAVMF_CODE", "SEXOS_QEMU_FIRMWARE", "SEXOS_GATE_FIRMWARE")
    )
    for key in env_keys:
        val = environ.get(key)
        if val:
            candidate = Path(val)
            if candidate.is_file():
                return candidate

    candidates = (
        search_paths
        if search_paths is not None
        else (DEFAULT_OVMF_SEARCH_PATHS if norm_arch == "x86_64" else DEFAULT_AAVMF_SEARCH_PATHS)
    )
    for path in candidates:
        if path.is_file():
            return path
    return None


def build_qemu_argv(
    profile: BootProfile | str,
    *,
    accel: str = "auto",
    image: str | Path | None = None,
    secondary_image: str | Path | None = None,
    firmware_path: str | Path | None = None,
    serial_log: str | Path | None = None,
    display: str | None = None,
    qmp_sock: str | Path | None = None,
    host_os: str | None = None,
    host_arch: str | None = None,
    kvm_available: bool | None = None,
    hvf_available: bool | None = None,
    firmware_search_paths: Sequence[Path] | None = None,
    env: Mapping[str, str] | None = None,
) -> list[str]:
    """Generate a deterministic QEMU argv list for a given BootProfile."""
    prof = get_profile(profile) if isinstance(profile, str) else profile
    resolved_accel = select_accelerator(
        prof.arch,
        accel,
        host_os=host_os,
        host_arch=host_arch,
        kvm_available=kvm_available,
        hvf_available=hvf_available,
    )

    if firmware_path is not None:
        fw_file = str(firmware_path)
    else:
        discovered = discover_firmware(
            prof.arch,
            search_paths=firmware_search_paths,
            env=env,
        )
        fw_file = str(discovered) if discovered is not None else prof.firmware_default

    cpu_model = prof.cpu_accel if resolved_accel in ("kvm", "hvf") else prof.cpu_tcg
    accel_arg = (
        "tcg,thread=multi"
        if resolved_accel == "tcg" and prof.smp > 1
        else resolved_accel
    )

    argv: list[str] = [
        prof.qemu_binary,
        "-M",
        prof.machine,
        "-accel",
        accel_arg,
        "-cpu",
        cpu_model,
        "-smp",
        str(prof.smp),
        "-m",
        f"{prof.memory_mib}M",
        "-drive",
        f"if=pflash,format=raw,readonly=on,file={fw_file}",
    ]

    # Display / GPU configuration
    resolved_display = prof.display_default if display is None else display
    argv.extend(["-vga", "none", "-device", prof.gpu_device])

    # Audio (VirtIO-Sound for studio profile)
    if prof.enable_audio:
        argv.extend(
            [
                "-audiodev",
                "none,id=snd0",
                "-device",
                "virtio-sound-pci,audiodev=snd0",
            ]
        )

    # Networking (VirtIO-Net)
    if prof.enable_net:
        argv.extend(
            [
                "-netdev",
                "user,id=net0",
                "-device",
                "virtio-net-pci,netdev=net0",
            ]
        )

    # USB controller + tablet input
    argv.extend(
        [
            "-device",
            f"{prof.usb_controller},id=xhci",
            "-device",
            "usb-tablet,bus=xhci.0",
        ]
    )

    # Storage: Live-USB, Dual A/B hotswap, or single VirtIO-Blk root disk
    if prof.dual_ab_hotswap:
        slot_a = str(image) if image is not None else "dist/sexos-slot-a.img"
        slot_b = str(secondary_image) if secondary_image is not None else "dist/sexos-slot-b.img"
        argv.extend(
            [
                "-drive",
                f"if=none,id=slot_a,file={slot_a},format=raw",
                "-device",
                "virtio-blk-pci,drive=slot_a,serial=sexos-slot-a,bootindex=1",
                "-drive",
                f"if=none,id=slot_b,file={slot_b},format=raw",
                "-device",
                "virtio-blk-pci,drive=slot_b,serial=sexos-slot-b,bootindex=2",
            ]
        )
    elif prof.live_usb_readonly:
        live_img = str(image) if image is not None else "dist/sexos-live-usb.img"
        argv.extend(
            [
                "-drive",
                f"if=none,id=liveusb,file={live_img},format=raw,readonly=on",
                "-device",
                "virtio-blk-pci,drive=liveusb,serial=sexos-live-usb,bootindex=1",
            ]
        )
    else:
        default_img = (
            "dist/sexos-aarch64.img" if prof.arch == "aarch64" else "dist/sexos-studio.img"
        )
        root_img = str(image) if image is not None else default_img
        argv.extend(
            [
                "-drive",
                f"if=none,id=rootdisk,file={root_img},format=raw",
                "-device",
                "virtio-blk-pci,drive=rootdisk,serial=sexos-root,bootindex=1",
            ]
        )

    # Watchdog for A/B hotswap rollback testing
    if prof.watchdog_device:
        argv.extend(
            [
                "-device",
                f"{prof.watchdog_device},id=wd0",
                "-watchdog-action",
                "reset",
            ]
        )

    for dev in prof.extra_devices:
        argv.extend(["-device", dev])

    # Serial console
    if serial_log is not None:
        argv.extend(["-serial", f"file:{serial_log}"])
    else:
        argv.extend(["-serial", "stdio"])

    if qmp_sock is not None:
        argv.extend(["-qmp", f"unix:{qmp_sock},server=on,wait=off"])

    argv.extend(["-display", resolved_display])
    if prof.no_reboot:
        argv.append("-no-reboot")

    return argv


@dataclass(frozen=True)
class SerialLogVerification:
    """Result of validating a SexOS QEMU serial boot log."""

    passed: bool
    found_markers: tuple[str, ...]
    missing_markers: tuple[str, ...]
    fatal_matches: tuple[str, ...]
    timed_out: bool
    line_count: int
    summary: str

    def to_dict(self) -> dict[str, object]:
        return {
            "passed": self.passed,
            "found_markers": list(self.found_markers),
            "missing_markers": list(self.missing_markers),
            "fatal_matches": list(self.fatal_matches),
            "timed_out": self.timed_out,
            "line_count": self.line_count,
            "summary": self.summary,
        }


def verify_serial_log_text(
    text: str,
    *,
    required_markers: Sequence[tuple[str, str]] = REQUIRED_READINESS_MARKERS,
    fatal_patterns: Sequence[tuple[str, str]] = FATAL_FAULT_PATTERNS,
    timeout_patterns: Sequence[str] = TIMEOUT_PATTERNS,
) -> SerialLogVerification:
    """Validate serial boot log contents against readiness markers and fault/timeout rules."""
    lines = text.splitlines()
    found: list[str] = []
    missing: list[str] = []
    for label, pattern in required_markers:
        if re.search(pattern, text):
            found.append(label)
        else:
            missing.append(label)

    fatal_hits: list[str] = []
    for label, pattern in fatal_patterns:
        if re.search(pattern, text, flags=re.IGNORECASE if label == "panicked at" else 0):
            fatal_hits.append(label)

    explicit_timeout = any(re.search(pat, text) for pat in timeout_patterns)
    timed_out = explicit_timeout or (len(lines) == 0) or (len(missing) > 0 and len(fatal_hits) == 0)
    passed = (len(missing) == 0) and (len(fatal_hits) == 0) and (not explicit_timeout)

    if passed:
        summary = f"PASS: all {len(found)} readiness markers observed with 0 fatal faults ({len(lines)} lines)"
    else:
        reasons: list[str] = []
        if fatal_hits:
            reasons.append("fatal faults: " + ", ".join(fatal_hits))
        if explicit_timeout:
            reasons.append("explicit boot timeout detected")
        if missing:
            reasons.append("missing markers: " + ", ".join(missing))
        if len(lines) == 0:
            reasons.append("empty serial log")
        summary = "FAIL: " + "; ".join(reasons)

    return SerialLogVerification(
        passed=passed,
        found_markers=tuple(found),
        missing_markers=tuple(missing),
        fatal_matches=tuple(fatal_hits),
        timed_out=timed_out,
        line_count=len(lines),
        summary=summary,
    )


def verify_serial_log(path: str | Path) -> SerialLogVerification:
    """Read and verify a serial boot log file from disk."""
    log_path = Path(path)
    if not log_path.is_file():
        return SerialLogVerification(
            passed=False,
            found_markers=(),
            missing_markers=tuple(label for label, _ in REQUIRED_READINESS_MARKERS),
            fatal_matches=(),
            timed_out=True,
            line_count=0,
            summary=f"FAIL: serial log file not found: {log_path}",
        )
    content = log_path.read_text(encoding="utf-8", errors="replace")
    return verify_serial_log_text(content)


def format_command(argv: Sequence[str]) -> str:
    """Format an argv list into a reproducible shell command string."""
    return " ".join(shlex.quote(arg) for arg in argv)


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Reproducible SexOS QEMU/OVMF Boot Profile Matrix Generator & Serial Log Harness."
    )
    parser.add_argument(
        "--list",
        action="store_true",
        help="List all deterministic QEMU boot profiles.",
    )
    parser.add_argument(
        "--profile",
        choices=tuple(BOOT_PROFILES.keys()),
        help="Select a boot profile by canonical name.",
    )
    parser.add_argument(
        "--print-cmd",
        action="store_true",
        help="Print the deterministic QEMU command for --profile.",
    )
    parser.add_argument(
        "--accel",
        choices=VALID_ACCELS,
        default="auto",
        help="QEMU accelerator selection (default: auto).",
    )
    parser.add_argument(
        "--image",
        help="Primary disk or Live-USB image path.",
    )
    parser.add_argument(
        "--secondary-image",
        help="Secondary slot B disk image path (used by x86_64-uefi-ab-hotswap).",
    )
    parser.add_argument(
        "--firmware",
        help="Explicit OVMF/AAVMF firmware code image path.",
    )
    parser.add_argument(
        "--serial-log",
        help="Capture serial output to file instead of stdio.",
    )
    parser.add_argument(
        "--display",
        help="Override QEMU display mode (default: none).",
    )
    parser.add_argument(
        "--qmp",
        help="Optional QMP unix socket path.",
    )
    parser.add_argument(
        "--verify-serial-log",
        metavar="PATH",
        help="Verify a captured QEMU serial boot log for readiness markers and zero faults.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit machine-readable JSON output.",
    )
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    if args.list:
        profiles = list_profiles()
        if args.json:
            print(json.dumps([p.to_dict() for p in profiles], indent=2))
        else:
            for p in profiles:
                print(
                    f"{p.name:24s} arch={p.arch:7s} smp={p.smp} mem={p.memory_mib}M "
                    f"machine={p.machine:18s} {p.description}"
                )
        return 0

    if args.verify_serial_log is not None:
        result = verify_serial_log(args.verify_serial_log)
        if args.json:
            print(json.dumps(result.to_dict(), indent=2))
        else:
            print(result.summary)
        return 0 if result.passed else 1

    if args.print_cmd:
        if not args.profile:
            parser.error("--print-cmd requires --profile <name>")
        cmd_argv = build_qemu_argv(
            args.profile,
            accel=args.accel,
            image=args.image,
            secondary_image=args.secondary_image,
            firmware_path=args.firmware,
            serial_log=args.serial_log,
            display=args.display,
            qmp_sock=args.qmp,
        )
        if args.json:
            print(json.dumps({"profile": args.profile, "argv": cmd_argv}, indent=2))
        else:
            print(format_command(cmd_argv))
        return 0

    parser.print_help()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
