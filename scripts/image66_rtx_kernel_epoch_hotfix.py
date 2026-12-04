#!/usr/bin/env python3
"""Overlay the read-only GPU epoch query on the exact accepted v317 image."""
import argparse
import hashlib
import json
import shutil
import subprocess
import tempfile
from pathlib import Path

from check_image66_rtx import extract, verify_elf

V317_SHA256 = "ca1dc0ff5306f82f7b0857e43ada8216be4158efcf0da1fd109c53f6ce0cdaa5"
MODULE = "sexos-kernel"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("kernel", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    if digest(args.base) != V317_SHA256:
        parser.error("base is not the accepted v317 image")
    verify_elf(args.kernel, kernel=True)
    if args.output.exists():
        parser.error("output already exists")
    shutil.copyfile(args.base, args.output)
    subprocess.run(["mcopy", "-o", "-i", str(args.output), str(args.kernel), f"::/{MODULE}"], check=True)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        before = extract(args.base, root / "before")
        after = extract(args.output, root / "after")
        if before.keys() != after.keys():
            raise ValueError("FAT inventory changed")
        changed = {name for name in before if before[name] != after[name]}
        if changed != {MODULE} or after[MODULE] != digest(args.kernel):
            raise ValueError(f"unexpected replacement set: {changed}")
    print(json.dumps({"base_sha256": V317_SHA256, "image_sha256": digest(args.output),
                      "kernel_sha256": digest(args.kernel), "changed": [MODULE]}, indent=2))


if __name__ == "__main__":
    main()
