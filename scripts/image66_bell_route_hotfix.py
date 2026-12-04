#!/usr/bin/env python3
"""Overlay only Bell on the exact accepted v318 Image 66 boot image."""
import argparse
import hashlib
import json
import shutil
import subprocess
import tempfile
from pathlib import Path

from check_image66_rtx import extract, verify_elf

V318_SHA256 = "1f84d53c16f8d5bc0ad291d273cb86dac3307548dbc5bba319f268825ec93624"
MODULE = "servers/sexbell"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("sexbell", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    if digest(args.base) != V318_SHA256:
        parser.error("base is not the accepted v318 image")
    verify_elf(args.sexbell, kernel=False)
    if args.output.exists():
        parser.error("output already exists")
    shutil.copyfile(args.base, args.output)
    subprocess.run(["mcopy", "-o", "-i", str(args.output), str(args.sexbell), f"::/{MODULE}"], check=True)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        before = extract(args.base, root / "before")
        after = extract(args.output, root / "after")
        if before.keys() != after.keys():
            raise ValueError("FAT inventory changed")
        changed = {name for name in before if before[name] != after[name]}
        if changed != {MODULE} or after[MODULE] != digest(args.sexbell):
            raise ValueError(f"unexpected replacement set: {changed}")
    print(json.dumps({"base_sha256": V318_SHA256, "image_sha256": digest(args.output),
                      "bell_sha256": digest(args.sexbell), "changed": [MODULE]}, indent=2))


if __name__ == "__main__":
    main()
