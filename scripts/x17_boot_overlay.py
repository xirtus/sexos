#!/usr/bin/env python3
"""Compose an x17 test boot image from a verified parent and rebuilt driver modules."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile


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


def compose(base, base_sha256, output, modules):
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
    parser.add_argument("--kernel", type=Path, help="rebuilt kernel when test changes require it")
    parser.add_argument("--spindle", type=Path, help="rebuilt boot Spindle when test changes require it")
    args = parser.parse_args()
    modules = {"servers/sexgpu-nv": args.gpu}
    if args.kernel is not None:
        modules["sexos-kernel"] = args.kernel
    if args.spindle is not None:
        modules["apps/spindle"] = args.spindle
    try:
        print(json.dumps(compose(args.base, args.base_sha256, args.output, modules), indent=2))
    except (OSError, ValueError) as error:
        parser.exit(1, f"x17 boot overlay: {error}\n")


if __name__ == "__main__":
    main()
