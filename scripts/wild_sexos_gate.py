#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Boot a current SexOS image and launch the native Wild linker from its program store."""

import argparse
import hashlib
import http.server
import json
import os
from pathlib import Path
import shutil
import threading
import time

from install_program import fits, install
from quil_autosave_gate import boot

ROOT = Path(__file__).resolve().parents[1]


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--iso", required=True, type=Path)
    parser.add_argument("--source-disk", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--wild", type=Path, default=ROOT / "target/wild/sexos/wild")
    parser.add_argument("--resolution", default="1280x800")
    parser.add_argument("--version", action="store_true", help="Fetch into /bin and check wild --version")
    args = parser.parse_args()

    image = args.wild.read_bytes()
    if image[:4] != b"\x7fELF" or not fits([("wild", image)]):
        raise SystemExit("native Wild is missing, not an ELF, or exceeds the program store")

    args.out.mkdir(parents=True, exist_ok=True)
    disk = args.out / "nvme.img"
    shutil.copyfile(args.source_disk, disk)
    with disk.open("r+b") as target:
        target.truncate(max(target.seek(0, 2), 1024**3))
    install(disk, [("wild", image)])

    server = None
    if args.version:
        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                if self.path != "/bin/wild":
                    self.send_error(404)
                    return
                self.send_response(200)
                self.send_header("Content-Length", str(len(image)))
                self.send_header("ETag", f'"{hashlib.sha256(image).hexdigest()[:16]}"')
                self.end_headers()
                self.wfile.write(image)

            def log_message(self, *_args):
                pass

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        os.environ["SEXOS_GATE_NIC"] = "-netdev user,id=n0 -device e1000e,netdev=n0"

    os.environ.setdefault("SEXOS_GATE_BOUND", "1200")
    os.environ.setdefault("SEXOS_GATE_MEMORY", "4G")
    guest = boot(args.iso, disk, args.out, "wild-sexos", args.resolution)
    try:
        log = guest["text"]
        qmp = guest["q"]
        guest["wait"](r"\[app.private.retired\] target=41 ", 0, 120)

        def spindle(command: str) -> int:
            guest["focus"](153)
            time.sleep(0.5)
            start = len(log())
            keys = {" ": "spc", "/": "slash", ".": "dot", "-": "minus", ":": "semicolon"}
            for character in command:
                if character == ":":
                    qmp.cmd("send-key", {"keys": [
                        {"type": "qcode", "data": "shift"},
                        {"type": "qcode", "data": "semicolon"},
                    ], "hold-time": 80})
                else:
                    qmp.key(keys.get(character, character))
                time.sleep(0.05)
            qmp.key("ret")
            return start

        if args.version:
            start = spindle(f"fetch http://10.0.2.2:{server.server_address[1]}/bin/wild /bin/wild")
            saved = guest["wait"](rf"\[spindle.fetch.line\] Saved {len(image)} bytes", start, 900)
            if not saved:
                raise AssertionError("Wild fetch did not complete")
            start = spindle("run wild --version")
        else:
            start = spindle("run wild")
            guest["wait"](rf"\[files.program.read\] bytes={len(image)} lba=\d+", start, 180)
        loaded = guest["wait"](rf"\[app.program.loaded\] target=(\d+) task=(\d+) bytes={len(image)} ", start, 180)
        exited = guest["wait"](r"\[std.exit\] target=(\d+) task=(\d+) status=(\d+)\n", start, 240)
        if (loaded[1], loaded[2]) != (exited[1], exited[2]):
            raise AssertionError("Wild exit did not match the loaded program")
        tail = log()[start:]
        if "KERNEL PANIC" in tail or "[std.abort]" in tail:
            raise AssertionError("Wild triggered a kernel panic or std abort")
        if args.version and (int(exited[3]) != 0 or "[std.out] Wild " not in tail):
            raise AssertionError("Wild --version did not return its banner and status 0")
        proof = {
            "ok": True,
            "program": "wild",
            "bytes": len(image),
            "target": int(exited[1]),
            "task": int(exited[2]),
            "exit_status": int(exited[3]),
            "version": args.version,
        }
        (args.out / "result.json").write_text(json.dumps(proof, indent=2) + "\n")
        print(proof)
    finally:
        guest["stop"]()
        if server is not None:
            server.shutdown()


if __name__ == "__main__":
    main()
