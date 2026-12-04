#!/usr/bin/env python3
"""Build a one-module GA104 compute probe from an exact accepted image."""
import argparse
import hashlib
import json
import shutil
import subprocess
import tempfile
from pathlib import Path

from check_image66_rtx import extract, verify_elf

V319_SHA256 = "05c8f28c81eb7a58e417bca9dd31254e3fd451bba3a0b6aaea419b2957a243c2"
MODULE = "servers/sexgpu-nv"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("sexgpu_nv", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--base-sha256", default=V319_SHA256,
                        help="expected SHA-256 of the exact accepted base image")
    args = parser.parse_args()
    if len(args.base_sha256) != 64 or any(c not in "0123456789abcdef" for c in args.base_sha256):
        parser.error("--base-sha256 must be 64 lowercase hexadecimal digits")
    if digest(args.base) != args.base_sha256:
        parser.error("base image does not match --base-sha256")
    verify_elf(args.sexgpu_nv, kernel=False)
    if args.output.exists():
        parser.error("output already exists")
    shutil.copyfile(args.base, args.output)
    subprocess.run(["mcopy", "-o", "-i", str(args.output), str(args.sexgpu_nv), f"::/{MODULE}"], check=True)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        before = extract(args.base, root / "before")
        after = extract(args.output, root / "after")
        if before.keys() != after.keys():
            raise ValueError("FAT inventory changed")
        changed = {name for name in before if before[name] != after[name]}
        if changed != {MODULE} or after[MODULE] != digest(args.sexgpu_nv):
            raise ValueError(f"unexpected replacement set: {changed}")
    print(json.dumps({"base_sha256": args.base_sha256, "image_sha256": digest(args.output),
                      "gpu_sha256": digest(args.sexgpu_nv), "changed": [MODULE]}, indent=2))


if __name__ == "__main__":
    main()
