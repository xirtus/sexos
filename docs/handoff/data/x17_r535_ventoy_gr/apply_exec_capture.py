#!/usr/bin/env python3
"""Check or apply the bounded EXEC capture to the copied pinned Nouveau tree."""
import argparse
import hashlib
import subprocess
from pathlib import Path

DRIVER = Path("drivers/gpu/drm/nouveau")
EXPECTED = {
    "nouveau_exec.c": "cc81c23cf3d3ebcafd9f377c0eab4456e46b9c68ad2a6cfda9ac10d7dbc13b51",
    "nouveau_exec.h": "c3e7ba5423d8d49f40331e1529d9750ed0f24d20c1ddef950631f5bf39de2115",
}
PATCH = Path(__file__).resolve().with_name("nouveau-exec-v1.patch")


def patch_source(root: Path, apply: bool) -> None:
    for filename, expected in EXPECTED.items():
        actual = hashlib.sha256((root / DRIVER / filename).read_bytes()).hexdigest()
        if actual != expected:
            raise ValueError(f"{filename} differs from pinned v6.13.8 preimage: {actual}")
    drm = (root / DRIVER / "nouveau_drm.c").read_text()
    if (drm.count("nouveau_r535_gpfifo_capture_init();") != 1
            or drm.count("nouveau_r535_gpfifo_capture_fini();") != 2
            or "nouveau_r535_exec_capture_" in drm):
        raise ValueError("expected exactly one v7 init and two v7 teardown anchors")
    cmd = ["git", "apply", "--whitespace=error"]
    subprocess.run([*cmd, "--check", PATCH], cwd=root, check=True)
    if apply:
        subprocess.run([*cmd, PATCH], cwd=root, check=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source_root", type=Path)
    parser.add_argument("--apply", action="store_true", help="modify the copied tree after checking")
    args = parser.parse_args()
    try:
        patch_source(args.source_root, args.apply)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.error(str(error))
    print("applied" if args.apply else "anchors verified")


if __name__ == "__main__":
    main()
