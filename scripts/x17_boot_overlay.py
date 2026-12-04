#!/usr/bin/env python3
"""Compose an x17 test boot image from a verified parent and rebuilt driver modules."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile


GPU = "servers/sexgpu-nv"
DISPLAY = "servers/sexdisplay"
SHELL = "servers/silk-shell"
BELL = "servers/sexbell"
KERNEL = "sexos-kernel"
SPINDLE = "apps/spindle"
ACPI = "servers/sexacpi"


def verify_server_elf(path, name):
    """The boot loader rebases ring-3 servers; ET_EXEC faults on globals."""
    with path.open("rb") as stream:
        header = stream.read(20)
    if (len(header) < 20 or header[:6] != b"\x7fELF\x02\x01"
            or struct.unpack_from("<HH", header, 16) != (3, 62)):
        raise ValueError(f"{name} ELF must be x86-64 ET_DYN (build with PIC and -pie)")


def verify_gpu_elf(path):
    verify_server_elf(path, "GPU")


def verify_kernel_elf(path):
    """Limine's x86 kernel entry and every load segment must be higher-half."""
    data = path.read_bytes()
    if len(data) < 64 or data[:6] != b"\x7fELF\x02\x01" or struct.unpack_from("<HH", data, 16) != (2, 62):
        raise ValueError("kernel ELF must be x86-64 ET_EXEC")
    entry, phoff = struct.unpack_from("<QQ", data, 24)
    phentsize, phnum = struct.unpack_from("<HH", data, 54)
    higher_half = 0xffff_ffff_8000_0000
    if entry < higher_half or phentsize < 56 or phnum == 0 or phoff + phentsize * phnum > len(data):
        raise ValueError("kernel ELF must have a higher-half entry and complete program headers")
    loads = 0
    page_flags = {}
    for index in range(phnum):
        offset = phoff + index * phentsize
        p_type, flags, _file_offset, vaddr, _paddr, _file_size, mem_size, _align = struct.unpack_from("<IIQQQQQQ", data, offset)
        if p_type == 1:
            loads += 1
            if vaddr < higher_half or mem_size == 0:
                raise ValueError("kernel ELF has a lower-half or empty load segment")
            first_page = vaddr >> 12
            last_page = (vaddr + mem_size - 1) >> 12
            for page in range(first_page, last_page + 1):
                previous = page_flags.setdefault(page, flags)
                if previous != flags:
                    raise ValueError("kernel ELF has load segments with different permissions sharing a page")
    if loads == 0:
        raise ValueError("kernel ELF has no load segments")


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def mcopy(*args):
    result = subprocess.run(["mcopy", *args], capture_output=True, text=True)
    if result.returncode:
        raise ValueError(result.stderr.strip() or "mcopy failed")


def inventory(image, directory):
    directory.mkdir()
    mcopy("-s", "-i", image, "::/*", directory)
    return {
        path.relative_to(directory).as_posix().lower(): sha256(path)
        for path in directory.rglob("*")
        if path.is_file()
    }


def verify(base, candidate, receipt):
    """Recheck a staged candidate against the parent before signing."""
    if not isinstance(receipt, dict):
        raise ValueError("invalid overlay receipt")
    modules = receipt.get("modules")
    if not isinstance(modules, dict) or GPU not in modules or modules.keys() - {GPU, DISPLAY, SHELL, BELL, KERNEL, SPINDLE, ACPI}:
        raise ValueError("invalid overlay module inventory")
    if receipt.get("parent_sha256") != sha256(base):
        raise ValueError("parent boot image does not match the overlay receipt")
    if receipt.get("image_sha256") != sha256(candidate) or candidate.stat().st_size != base.stat().st_size:
        raise ValueError("candidate boot image does not match the overlay receipt")
    with tempfile.TemporaryDirectory(prefix="x17-verify-overlay-") as work:
        scratch = Path(work)
        before = inventory(base, scratch / "before")
        after = inventory(candidate, scratch / "after")
        if modules.keys() - before.keys() or after != (before | modules):
            raise ValueError("overlay changed boot files outside the recorded replacements")


def compose(base, base_sha256, output, modules):
    if GPU not in modules or modules.keys() - {GPU, DISPLAY, SHELL, BELL, KERNEL, SPINDLE, ACPI}:
        raise ValueError("invalid overlay module inventory")
    verify_gpu_elf(modules[GPU])
    if DISPLAY in modules:
        verify_server_elf(modules[DISPLAY], "Display")
    if SHELL in modules:
        verify_server_elf(modules[SHELL], "Silk Shell")
    if BELL in modules:
        verify_server_elf(modules[BELL], "Bell")
    if KERNEL in modules:
        verify_kernel_elf(modules[KERNEL])
    output_path = output.resolve()
    if output_path == base.resolve() or any(output_path == source.resolve() for source in modules.values()):
        raise ValueError("output must be distinct from the parent image and replacement files")
    output.parent.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix=".x17-overlay-", dir=output.parent) as work:
        scratch = Path(work)
        candidate = scratch / "boot.img"
        shutil.copyfile(base, candidate)
        expected = sha256(candidate)
        if expected != base_sha256.lower():
            raise ValueError(f"parent image digest mismatch ({expected})")
        before = inventory(candidate, scratch / "before")
        installed = {}
        for destination, source in modules.items():
            if destination not in before:
                raise ValueError(f"parent image has no {destination}")
            installed[destination] = sha256(source)
            mcopy("-o", "-i", candidate, source, f"::/{destination}")

        after = inventory(candidate, scratch / "after")
        if after != (before | installed) or candidate.stat().st_size != base.stat().st_size:
            raise ValueError("FAT image contents differ from the verified parent and requested modules")

        receipt = {
            "parent_sha256": expected,
            "image_sha256": sha256(candidate),
            "modules": installed,
            "unchanged_files": sum(before.get(name) == digest for name, digest in after.items()),
        }
        candidate.replace(output)
        return receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", type=Path, required=True, help="boot.img from a verified x17 release")
    parser.add_argument("--base-sha256", required=True, help="expected SHA-256 of the parent boot.img")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--gpu", type=Path, required=True, help="rebuilt sexgpu-nv ELF")
    parser.add_argument("--display", type=Path, help="rebuilt sexdisplay ELF for a desktop snapshot trial")
    parser.add_argument("--silk-shell", type=Path, help="rebuilt Silk Shell ELF for a fullscreen trial")
    parser.add_argument("--sexbell", type=Path, help="rebuilt Bell ELF for a read-only HDMI-audio diagnostic")
    parser.add_argument("--kernel", type=Path, help="rebuilt kernel when test changes require it")
    parser.add_argument("--spindle", type=Path, help="rebuilt boot Spindle when test changes require it")
    parser.add_argument("--sexacpi", type=Path, help="rebuilt ACPI service when testing GPU power custody")
    args = parser.parse_args()
    modules = {GPU: args.gpu}
    if args.display is not None:
        modules[DISPLAY] = args.display
    if args.silk_shell is not None:
        modules[SHELL] = args.silk_shell
    if args.sexbell is not None:
        modules[BELL] = args.sexbell
    if args.kernel is not None:
        modules[KERNEL] = args.kernel
    if args.spindle is not None:
        modules[SPINDLE] = args.spindle
    if args.sexacpi is not None:
        modules[ACPI] = args.sexacpi
    try:
        print(json.dumps(compose(args.base, args.base_sha256, args.output, modules), indent=2))
    except (OSError, ValueError) as error:
        parser.exit(1, f"x17 boot overlay: {error}\n")


if __name__ == "__main__":
    main()
