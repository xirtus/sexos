#!/usr/bin/env python3
"""Prepare an isolated R535 follow-on kernel tree; never package or stage an ISO."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from datetime import datetime, timezone

HASH = re.compile(r"[0-9a-f]{64}\Z")
ORDER = ["v5", "v6", "v7", "follow_on"]
GATES = ["full_module_link", "module_signature_vermagic", "live_nvk_interposition",
         "iso_boot_metadata", "qemu_export_reboot", "ventoy_postwrite_hash",
         "ventoy_readonly_remount_hash", "x17_hardware"]


def sha(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def safe_file(root, rel):
    candidate = Path(rel)
    if candidate.is_absolute() or not candidate.parts or ".." in candidate.parts:
        raise ValueError(f"unsafe relative path: {rel}")
    path = root / candidate
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"missing or symlink input: {path}")
    return path


def require_hash(value):
    if not isinstance(value, str) or not HASH.fullmatch(value):
        raise ValueError("expected lowercase SHA-256 digest")
    return value


def verify(path, expected):
    actual = sha(path)
    if actual != require_hash(expected):
        raise ValueError(f"SHA-256 mismatch: {path}: expected {expected}, got {actual}")
    return actual


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("output", type=Path, help="new, empty-path destination for a reflink tree")
    args = parser.parse_args()
    manifest = args.manifest.resolve(strict=True)
    output = args.output.resolve()
    data = json.loads(manifest.read_text())
    receipt = {"schema": 1, "created_utc": datetime.now(timezone.utc).isoformat(),
               "manifest_sha256": sha(manifest), "state": "FAILED",
               "gates": {gate: "PENDING" for gate in GATES}}
    output_created = False
    try:
        if data.get("schema") != 1:
            raise ValueError("unsupported manifest schema")
        source = Path(data["source_tree"]).resolve(strict=True)
        iso = Path(data["baseline_iso"]["path"]).resolve(strict=True)
        if not source.is_dir() or output.exists():
            raise ValueError("source must be a directory and output must not exist")
        if output == source or source in output.parents or output in source.parents:
            raise ValueError("output overlaps source tree")
        if str(output).startswith("/run/media/") or str(output).startswith("/dev/"):
            raise ValueError("output on removable/device path is forbidden")
        base = data["base_applied"]
        patches = data["patches"]
        names = base + [item["name"] for item in patches]
        if names != ORDER[:len(names)] or not patches or len(names) > len(ORDER):
            raise ValueError("patch order must be v5, v6, v7, follow_on")
        if len(set(names)) != len(names):
            raise ValueError("duplicate patch stage")
        receipt["baseline_iso_sha256"] = verify(iso, data["baseline_iso"]["sha256"])
        receipt["source_tree"] = str(source)
        receipt["baseline_iso"] = str(iso)
        receipt["base_applied"] = base
        receipt["pinned_files"] = {}
        for item in data["pinned_files"]:
            path = safe_file(source, item["path"])
            receipt["pinned_files"][item["path"]] = verify(path, item["sha256"])
        receipt["patches"] = []
        for item in patches:
            path = Path(item["path"]).resolve(strict=True)
            if path.is_symlink() or not path.is_file():
                raise ValueError(f"missing or symlink patch: {path}")
            receipt["patches"].append({"name": item["name"], "path": str(path),
                                       "sha256": verify(path, item["sha256"])})
        output_created = True
        subprocess.run(["cp", "-a", "--reflink=always", "--", str(source), str(output)],
                       check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        for item in receipt["patches"]:
            subprocess.run(["git", "-C", str(output), "apply", "--check", item["path"]],
                           check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            subprocess.run(["git", "-C", str(output), "apply", item["path"]],
                           check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        receipt["state"] = "PREPARED_SOURCE_ONLY"
        receipt["prepared_tree"] = str(output)
    except (KeyError, TypeError, ValueError, OSError, subprocess.CalledProcessError) as exc:
        receipt["error"] = str(exc)
        if isinstance(exc, subprocess.CalledProcessError):
            receipt["error_stderr"] = exc.stderr[-2000:]
        if output_created and output.exists():
            shutil.rmtree(output)
    receipt_path = output.parent / (output.name + ".build-stage.json")
    receipt_path.write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n")
    print(receipt_path)
    return 0 if receipt["state"] == "PREPARED_SOURCE_ONLY" else 1


if __name__ == "__main__":
    sys.exit(main())
