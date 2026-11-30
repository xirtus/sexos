#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Launch the freestanding V8 BigInt probe in a fresh SexOS QEMU guest."""

import argparse
import hashlib
import json
from pathlib import Path
import time

from install_program import install
from quil_autosave_gate import boot


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--iso", required=True, type=Path)
    parser.add_argument("--elf", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    image = args.elf.read_bytes()
    disk = args.out / "nvme.img"
    with disk.open("xb") as target:
        target.truncate(1024**3)
    install(disk, [("v8bigint", image)])
    guest = boot(args.iso, disk, args.out, "v8bigint", "1280x800")
    try:
        guest["wait"](r"\[app.private.retired\] target=41 ")
        guest["focus"](153)
        time.sleep(0.5)
        start = guest["size"]()
        for char in "run v8bigint":
            guest["q"].key("spc" if char == " " else char)
            time.sleep(0.05)
        guest["q"].key("ret")
        loaded = guest["wait"](
            rf"\[app.program.loaded\] target=(\d+) task=(\d+) bytes={len(image)} ", start
        )
        target, task = loaded.groups()
        marker = guest["wait"](
            rf"\[v8.bigint\] target={target} task={task} status=(\d+)\n", start
        )
        if marker[1] != "0":
            raise RuntimeError(f"guest BigInt check failed with status {marker[1]}")
        guest["wait"](
            rf"\[task.finish\] pd={target} task={task} reason=0 terminal=1\b", start
        )
        proof = dict(target=int(target), task=int(task), status=0, bytes=len(image),
                     elf_sha256=hashlib.sha256(image).hexdigest())
        (args.out / "result.json").write_text(json.dumps(proof, indent=2) + "\n")
        print(proof)
    finally:
        guest["stop"]()


if __name__ == "__main__":
    main()
