#!/usr/bin/env python3
"""Overlay the recovery-only ACPI guard on the exact accepted v316 image."""
import argparse
import hashlib
import json
import shutil
import subprocess
import tempfile
from pathlib import Path

from check_image66_rtx import extract, verify_elf

V316_SHA256 = "90dfa03827abac40c2bd42c70ea1f94ab70a64442c1c8649f48ac23f3f6476c2"
MODULE = "servers/sexacpi"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("sexacpi", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    if digest(args.base) != V316_SHA256:
        parser.error("base is not the accepted v316 image")
    verify_elf(args.sexacpi, kernel=False)
    if args.output.exists():
        parser.error("output already exists")
    shutil.copyfile(args.base, args.output)
    subprocess.run(["mcopy", "-o", "-i", str(args.output), str(args.sexacpi), f"::/{MODULE}"], check=True)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        before = extract(args.base, root / "before")
        after = extract(args.output, root / "after")
        if before.keys() != after.keys():
            raise ValueError("FAT inventory changed")
        changed = {name for name in before if before[name] != after[name]}
        if changed != {MODULE} or after[MODULE] != digest(args.sexacpi):
            raise ValueError(f"unexpected replacement set: {changed}")
    print(json.dumps({"base_sha256": V316_SHA256, "image_sha256": digest(args.output),
                      "module_sha256": digest(args.sexacpi), "changed": [MODULE]}, indent=2))


if __name__ == "__main__":
    main()
