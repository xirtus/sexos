#!/usr/bin/env python3
"""Check the complete Image 66 FAT inventory after replacing the x17 modules."""
import argparse
import hashlib
import json
import re
import struct
import subprocess
import tempfile
from pathlib import Path

IMAGE66 = "fc5b2abd6a4fc697c036353bb31f7373e78cec06e47c52c2b4ae6e2739943da1"
REBUILT = {
    "apps/spindle", "servers/sexbell", "servers/sexdisplay",
    "servers/sexfiles", "servers/sexgpu-nv", "servers/sexacpi", "servers/silk-shell", "sexos-kernel",
}
EXTERNAL_FIRMWARE = "EFI/SEXOS/NVGSP.PAK"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def extract(image, directory):
    directory.mkdir()
    subprocess.run(["mcopy", "-s", "-i", str(image), "::*", str(directory)], check=True)
    return {path.relative_to(directory).as_posix(): digest(path.read_bytes())
            for path in directory.rglob("*") if path.is_file()}


def verify_elf(path, kernel, *, static_pie=False):
    data = path.read_bytes()
    require(len(data) >= 64 and data[:7] == b"\x7fELF\x02\x01\x01",
            f"{path.name}: expected ELF64 little endian")
    kind, machine, version, entry, offset = struct.unpack_from("<HHIQQ", data, 16)
    header_size, size, count = struct.unpack_from("<HHH", data, 52)
    require(machine == 62 and kind == (2 if kernel else 3), f"{path.name}: wrong ELF type")
    require(version == 1 and header_size == 64 and offset >= header_size and count > 0
            and size == 56 and offset + count * size <= len(data), f"{path.name}: bad program headers")
    segments = [struct.unpack_from("<IIQQQQQQ", data, offset + i * size) for i in range(count)]
    loads = [segment for segment in segments if segment[0] == 1]
    require(any(flags & 1 and va <= entry < va + mem
                for _, flags, _, va, _, _, mem, _ in loads), f"{path.name}: entry outside executable load")
    for _, _, file_offset, va, _, length, mem, _ in loads:
        require(length <= mem and file_offset + length <= len(data), f"{path.name}: invalid load")
        if kernel:
            require(va >= 0xffffffff80000000, f"{path.name}: low kernel load")
    elf = {"type": "ET_EXEC" if kernel else "ET_DYN", "entry": hex(entry)}
    if static_pie:
        require(not kernel and all(segment[0] != 3 for segment in segments),
                f"{path.name}: static PIE must not have PT_INTERP")
        require(any(flags & 1 and va <= entry < va + length
                    for _, flags, _, va, _, length, _, _ in loads), f"{path.name}: entry is not file-backed")
        for _, _, file_offset, va, _, _, mem, align in loads:
            require(va + mem <= 1 << 64 and (align <= 1 or
                    (align & (align - 1) == 0 and va % align == file_offset % align)),
                    f"{path.name}: invalid load address or alignment")
        for _, _, file_offset, _, _, length, mem, _ in (s for s in segments if s[0] == 2):
            require(length > 0 and length % 16 == 0 and length <= mem
                    and file_offset + length <= len(data), f"{path.name}: invalid PT_DYNAMIC")
            for at in range(file_offset, file_offset + length, 16):
                tag, _ = struct.unpack_from("<qQ", data, at)
                require(tag != 1, f"{path.name}: static PIE has a DT_NEEDED dependency")
                if tag == 0:
                    break
            else:
                raise ValueError(f"{path.name}: missing DT_NULL")
        elf["load_segments"] = len(loads)
    return elf


def check(base, candidate):
    require(digest(base.read_bytes()) == IMAGE66, "base SHA does not match CI Image 66")
    with tempfile.TemporaryDirectory() as tmp:
        original, combined = (Path(tmp) / name for name in ["original", "combined"])
        before, after = extract(base, original), extract(candidate, combined)
        require(before.keys() == after.keys(), "FAT file inventory changed")
        changed = {key for key in after if before[key] != after[key]}
        require(changed == REBUILT, f"unexpected replacement set: {changed ^ REBUILT}")
        paths = re.findall(r"(?:KERNEL|MODULE)_PATH=boot:///([^\s]+)", (combined / "limine.cfg").read_text())
        require(set(paths) - after.keys() == {EXTERNAL_FIRMWARE}, "invalid boot module paths")
        elfs = {}
        for path, sha in after.items():
            kernel = path == "sexos-kernel"
            if kernel or path.startswith(("apps/", "servers/")):
                elfs[path] = {**verify_elf(combined / path, kernel), "sha256": sha}
        key_text = (Path(__file__).resolve().parents[1] / "keys/release.pub").read_text()
        key = next(line.strip() for line in key_text.splitlines() if re.fullmatch("[a-f0-9]{64}", line.strip()))
        for directory in [original, combined]:
            require(key.encode() in (directory / "servers/sexfiles").read_bytes(), "Files release key mismatch")
        return {"image_sha256": digest(candidate.read_bytes()), "files": len(after),
                "changed": sorted(changed), "installed_esp_dependency": EXTERNAL_FIRMWARE, "elf": elfs}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    print(json.dumps(check(args.base, args.candidate), indent=2))
