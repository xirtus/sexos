#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Boot the current SexOS image and run the native rustc version path."""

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
from quil_autosave_gate import boot  # noqa: E402


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--iso", required=True, type=Path)
    parser.add_argument("--rustc", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()

    image = args.rustc.read_bytes()
    if image[:4] != b"\x7fELF" or not fits([("rustc", image)]):
        raise SystemExit("rustc is missing, not an ELF, or exceeds the program store")
    args.out.mkdir(parents=True, exist_ok=False)
    disk = args.out / "nvme.img"
    with disk.open("wb") as stream:
        stream.truncate(1024**3)
    install(disk, [("rustc", image)])

    os.environ.setdefault("SEXOS_GATE_MEMORY", "4G")
    os.environ.setdefault("SEXOS_GATE_BOUND", "600")
    guest = boot(args.iso, disk, args.out, "rustc-version", "1280x800")
    try:
        text, qmp = guest["text"], guest["q"]
        guest["wait"](r"\[app.private.retired\] target=41 ", 0, 120)
        guest["focus"](153)
        time.sleep(0.5)
        start = len(text())
        for char in "run rustc --verbose --version":
            qmp.key({" ": "spc", "-": "minus"}.get(char, char))
            time.sleep(0.05)
        qmp.key("ret")

        loaded = guest["wait"](
            rf"\[app.program.loaded\] target=(\d+) task=(\d+) bytes={len(image)} ", start, 180
        )
        exited = guest["wait"](r"\[std.exit\] target=(\d+) task=(\d+) status=(\d+)\n", start, 240)
        if (loaded[1], loaded[2]) != (exited[1], exited[2]) or int(exited[3]) != 0:
            raise AssertionError("rustc did not exit 0 from the loaded program")
        output = re.findall(r"\[std.out\] ([^\n]*)\n", text()[start:])
        required = [
            "host: x86_64-sex-std",
            "commit-hash: 0e29c21d93abc9bdc330182be1fbd33cfd5fee68",
            "Cranelift version:",
        ]
        if not all(any(line.startswith(value) for line in output) for value in required):
            raise AssertionError(f"rustc version output incomplete: {output!r}")
        result = {
            "ok": True,
            "rustc_bytes": len(image),
            "rustc_sha256": hashlib.sha256(image).hexdigest(),
            "iso_sha256": hashlib.sha256(args.iso.read_bytes()).hexdigest(),
            "target": int(exited[1]),
            "task": int(exited[2]),
            "exit_status": int(exited[3]),
            "output": output,
        }
        (args.out / "result.json").write_text(json.dumps(result, indent=2) + "\n")
        print(json.dumps(result, indent=2))
    finally:
        guest["stop"]()


if __name__ == "__main__":
    main()
