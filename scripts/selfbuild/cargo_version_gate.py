#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Boot the current SexOS image and run the native cargo's version paths.

`cargo --version` proves the program loads and its start-up (folders, shell, config
discovery) works on SexOS; `cargo -vV` adds the build facts: the pinned commit, host
`x86_64-sex-std`, and that no libgit2 or libcurl is linked.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from install_program import fits, install  # noqa: E402
from lua_gate import qcodes  # noqa: E402
from quil_autosave_gate import boot  # noqa: E402

CARGO_COMMIT = "3efb1f477e99b42974b982d939fd100303cdf7db"


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--iso", required=True, type=Path)
    parser.add_argument("--cargo", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()

    image = args.cargo.read_bytes()
    if image[:4] != b"\x7fELF" or not fits([("cargo", image)]):
        raise SystemExit("cargo is missing, not an ELF, or exceeds the program store")
    args.out.mkdir(parents=True, exist_ok=False)
    disk = args.out / "nvme.img"
    with disk.open("wb") as stream:
        stream.truncate(1024**3)
    install(disk, [("cargo", image)])

    os.environ.setdefault("SEXOS_GATE_MEMORY", "4G")
    os.environ.setdefault("SEXOS_GATE_BOUND", "600")
    guest = boot(args.iso, disk, args.out, "cargo-version", "1280x800")
    try:
        text, qmp = guest["text"], guest["q"]
        guest["wait"](r"\[app.private.retired\] target=41 ", 0, 120)

        def run(command: str) -> tuple[list[str], int, int]:
            guest["focus"](153)
            time.sleep(0.5)
            start = len(text())
            for char in command:
                qmp.cmd("send-key", {"keys": [{"type": "qcode", "data": key} for key in qcodes(char)], "hold-time": 40})
                time.sleep(0.03)
            qmp.key("ret")
            loaded = guest["wait"](
                rf"\[app.program.loaded\] target=(\d+) task=(\d+) bytes={len(image)} ", start, 180
            )
            exited = guest["wait"](
                rf"\[std.exit\] target={loaded[1]} task={loaded[2]} status=(\d+)\n|\[std.abort\]", start, 240
            )
            output = re.findall(r"\[std.out\] ([^\n]*)\n", text()[start:])
            if exited[1] != "0":
                errors = re.findall(r"\[std.err\] ([^\n]*)", text()[start:])
                raise AssertionError(f"`{command}` exited {exited[1]}: {errors[-20:]!r}")
            return output, int(loaded[1]), int(loaded[2])

        short, _, _ = run("run cargo --version")
        if not any(line.startswith("cargo 1.") and "-nightly" in line for line in short):
            raise AssertionError(f"cargo --version output: {short!r}")
        verbose, target, task = run("run cargo -vV")
        required = [
            f"commit-hash: {CARGO_COMMIT}",
            "host: x86_64-sex-std",
            "libgit2: none",
            "libcurl: none",
            "os: SexOS",
        ]
        if not all(value in verbose for value in required):
            raise AssertionError(f"cargo -vV output incomplete: {verbose!r}")
        result = {
            "ok": True,
            "cargo_bytes": len(image),
            "cargo_sha256": hashlib.sha256(image).hexdigest(),
            "iso_sha256": hashlib.sha256(args.iso.read_bytes()).hexdigest(),
            "target": target,
            "task": task,
            "version": short,
            "verbose": verbose,
        }
        (args.out / "result.json").write_text(json.dumps(result, indent=2) + "\n")
        print(json.dumps(result, indent=2))
    finally:
        guest["stop"]()


if __name__ == "__main__":
    main()
