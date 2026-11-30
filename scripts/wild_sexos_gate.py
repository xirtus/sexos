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
import subprocess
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
    parser.add_argument("--retry-probe", action="store_true", help="Link a deterministic refused-byte fixture on SexOS")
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

    probe = None
    if args.retry_probe:
        source = ROOT / "scripts/selfbuild/fixtures/wild_retry_probe.s"
        obj = args.out / "wild-retry-probe.o"
        subprocess.run(["clang", "--target=x86_64-unknown-none-elf", "-c", str(source), "-o", str(obj)], check=True)
        probe = obj.read_bytes()
        host_wild = ROOT / "target/wild/bin/ld.wild"
        from key_bytes import scan
        base = args.out / "wild-retry-probe-default.elf"
        shuffled = args.out / "wild-retry-probe-seed1.elf"
        subprocess.run([str(host_wild), "-pie", "--no-gc-sections", str(obj), "-o", str(base)], check=True)
        subprocess.run([str(host_wild), "-pie", "--no-gc-sections", "--shuffle-sections=.text*=1", str(obj), "-o", str(shuffled)], check=True)
        if not scan(str(base)) or scan(str(shuffled)):
            raise AssertionError("Wild retry fixture lost its default-hit/seed-1-safe layout")

    server = None
    if args.version or args.retry_probe:
        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                payload = {"/bin/wild": image, "/bin/wild-retry-probe.o": probe}.get(self.path)
                if payload is None:
                    self.send_error(404)
                    return
                self.send_response(200)
                self.send_header("Content-Length", str(len(payload)))
                self.send_header("ETag", f'"{hashlib.sha256(payload).hexdigest()[:16]}"')
                self.end_headers()
                self.wfile.write(payload)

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

        if args.version or args.retry_probe:
            start = spindle(f"fetch http://10.0.2.2:{server.server_address[1]}/bin/wild /bin/wild")
            saved = guest["wait"](rf"\[spindle.fetch.line\] Saved {len(image)} bytes", start, 900)
            if not saved:
                raise AssertionError("Wild fetch did not complete")
            if args.retry_probe:
                for directory in ("/data", "/data/wild"):
                    start = spindle(f"mkdir {directory}")
                    if not guest["wait"](r"\[spindle.fs.result\] kind=3 status=[03] ", start, 120):
                        raise AssertionError(f"Could not prepare Wild folder {directory}")
                start = spindle(f"fetch http://10.0.2.2:{server.server_address[1]}/bin/wild-retry-probe.o /data/wild/wild-retry-probe.o")
                fetched = guest["wait"](r"\[spindle.fetch.line\] (Saved \d+ bytes|fetch: [^\n]*)", start, 900)
                if not fetched or fetched[1] != f"Saved {len(probe)} bytes":
                    raise AssertionError(f"Wild input fixture fetch failed: {fetched[1] if fetched else 'timeout'}")
                start = spindle("run wild -pie --no-gc-sections /wild-retry-probe.o -o /retry-probe.elf")
            else:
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
        if args.retry_probe and (int(exited[3]) != 0 or "safe executable layout at seed=1" not in tail):
            raise AssertionError("native Wild did not resolve the refused-byte fixture at seed 1")
        proof = {
            "ok": True,
            "program": "wild",
            "bytes": len(image),
            "target": int(exited[1]),
            "task": int(exited[2]),
            "exit_status": int(exited[3]),
            "version": args.version,
            "retry_probe": args.retry_probe,
        }
    finally:
        guest["stop"]()
        if server is not None:
            server.shutdown()

    if args.retry_probe:
        extractor = args.out / "sexfs-extract"
        subprocess.run(["rustc", "--edition=2021", "-O", "-A", "dead_code", "-A", "unused_attributes",
                        str(ROOT / "scripts/sexfs_extract.rs"), "-o", str(extractor)], check=True)
        linked = args.out / "retry-probe.elf"
        subprocess.run([str(extractor), str(disk), "/data/wild/retry-probe.elf", str(linked)], check=True)
        from key_bytes import scan
        if scan(str(linked)):
            raise AssertionError("native Wild emitted forbidden executable bytes")
        proof["linked_bytes"] = linked.stat().st_size
        proof["linked_sha256"] = hashlib.sha256(linked.read_bytes()).hexdigest()
    (args.out / "result.json").write_text(json.dumps(proof, indent=2) + "\n")
    print(proof)


if __name__ == "__main__":
    main()
