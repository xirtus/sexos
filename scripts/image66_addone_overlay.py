#!/usr/bin/env python3
"""Prepare an unsigned one-module GA104 add-one FAT image and JSON receipt."""
import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

from check_image66_rtx import extract, require, verify_elf

MODULE = "servers/sexgpu-nv"
FIXTURE = Path(__file__).resolve().parent / "ga104_nak_sm86/fixture/compute_add_one.sm86.bin"
DIAGNOSTICS = {
    "mesa": ("diagnostic-compute-gr-mesa-add-one", b"[nvidia.compute.mesa_add_one]"),
    "vram": ("diagnostic-compute-gr-vram-add-one", b"[nvidia.compute.vram_add_one]"),
    # The submit service carries the Mesa fixture but dispatches it only on a
    # client's PDX request (Spindle `gpu nvk add-one`).
    "nvk": ("nvk-submit-service", b"NVK fixture requires first boot epoch"),
}
# mtools honors SOURCE_DATE_EPOCH when creating the target's FAT entry.
MTOOLS_EPOCH = "315532800"  # 1980-01-01T00:00:00Z, the first FAT timestamp.


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def sha256(value):
    if not re.fullmatch(r"[a-fA-F0-9]{64}", value):
        raise argparse.ArgumentTypeError("expected 64 hexadecimal digits")
    return value.lower()


def build(base, base_sha, replacement, output, diagnostic, expected_image_sha=None):
    require(not output.exists() and not output.is_symlink(), "output already exists")
    feature, marker = DIAGNOSTICS[diagnostic]
    with tempfile.TemporaryDirectory(prefix=".ga104-overlay-", dir=output.parent) as temp:
        root = Path(temp)
        candidate = root / "candidate.img"
        module = root / "sexgpu-nv"
        shutil.copyfile(base, candidate)
        require(digest(candidate) == base_sha, "base image does not match --base-sha256")
        shutil.copyfile(replacement, module)
        elf = verify_elf(module, kernel=False, static_pie=True)
        module_bytes = module.read_bytes()
        require(marker in module_bytes and FIXTURE.read_bytes() in module_bytes,
                f"sexgpu-nv lacks the {feature} marker or pinned SM86 program")
        shader_markers = [m for name, (_, m) in DIAGNOSTICS.items() if name != "nvk"]
        allowed = {marker} | ({DIAGNOSTICS["mesa"][1]} if diagnostic == "nvk" else set())
        require(not any(other in module_bytes for other in shader_markers if other not in allowed)
                and (diagnostic == "nvk") == (DIAGNOSTICS["nvk"][1] in module_bytes)
                and b"[nvidia.nvk.execution_preflight]" not in module_bytes,
                "sexgpu-nv contains a different shader diagnostic or NVK service path")
        module_sha = digest(module)

        original = root / "before"
        combined = root / "after"
        before = extract(candidate, original)
        require(MODULE in before, "base does not contain servers/sexgpu-nv")
        paths = re.findall(r"^\s*MODULE_PATH=boot:///([^\s]+)", (original / "limine.cfg").read_text(), re.MULTILINE)
        require(MODULE in paths, "base limine.cfg does not load servers/sexgpu-nv")
        require(module_sha != before[MODULE], "replacement is identical to the base module")

        env = {**os.environ, "SOURCE_DATE_EPOCH": MTOOLS_EPOCH, "TZ": "UTC", "LC_ALL": "C"}
        subprocess.run(["mcopy", "-o", "-i", str(candidate), str(module), f"::/{MODULE}"],
                       env=env, check=True)
        after = extract(candidate, combined)
        require(before.keys() == after.keys(), "FAT file inventory changed")
        require({p.relative_to(original) for p in original.rglob("*") if p.is_dir()}
                == {p.relative_to(combined) for p in combined.rglob("*") if p.is_dir()},
                "FAT directory inventory changed")
        changed = {name for name in before if before[name] != after[name]}
        require(changed == {MODULE} and after[MODULE] == module_sha,
                f"unexpected replacement set: {sorted(changed)}")
        image_sha = digest(candidate)
        if expected_image_sha is not None:
            require(image_sha == expected_image_sha, "candidate does not match --expect-image-sha256")

        # Publish only after verification. A racing output creation also fails
        # rather than replacing somebody else's artifact.
        os.link(candidate, output)

    return {
        "base_sha256": base_sha, "image_sha256": image_sha,
        "gpu_base_sha256": before[MODULE], "gpu_sha256": module_sha,
        "feature": feature, "gpu_elf": elf, "files": len(after), "changed": sorted(changed),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path, help="exact accepted FAT image")
    parser.add_argument("sexgpu_nv", type=Path, help="standalone diagnostic ELF")
    parser.add_argument("output", type=Path, help="new unsigned FAT image")
    parser.add_argument("--base-sha256", type=sha256, required=True,
                        help="SHA-256 recorded for the accepted image")
    parser.add_argument("--diagnostic", choices=DIAGNOSTICS, default="mesa")
    parser.add_argument("--expect-image-sha256", type=sha256,
                        help="expected final image SHA-256 for a reproduction check")
    args = parser.parse_args()
    try:
        receipt = build(args.base, args.base_sha256, args.sexgpu_nv, args.output,
                        args.diagnostic, args.expect_image_sha256)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{parser.prog}: {error}\n")
    print(json.dumps(receipt, indent=2))


if __name__ == "__main__":
    main()
