#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Compile a no_std object with native rustc in the current SexOS image."""

import argparse
import hashlib
import http.server
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import threading
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from install_program import fits, install  # noqa: E402
from lua_gate import qcodes  # noqa: E402
from quil_autosave_gate import boot  # noqa: E402

SOURCE = b'#![no_std]\n#[unsafe(no_mangle)] pub extern "C" fn answer() -> u32 { 42 }\n'


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--iso", required=True, type=Path)
    parser.add_argument("--rustc", required=True, type=Path)
    parser.add_argument("--sysroot", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()

    libs = args.sysroot / "lib/rustlib/x86_64-sex-std/lib"
    core = list(libs.glob("libcore-*.rlib"))
    builtins = list(libs.glob("libcompiler_builtins-*.rlib"))
    if len(core) != 1 or len(builtins) != 1:
        raise SystemExit("expected one pinned core and compiler_builtins rlib")
    metadata = [core[0].with_suffix(".rmeta"), builtins[0].with_suffix(".rmeta")]
    if not all(path.is_file() for path in metadata):
        raise SystemExit("matching full core and compiler_builtins metadata is missing")
    image = args.rustc.read_bytes()
    if image[:4] != b"\x7fELF" or not fits([("rustc", image)]):
        raise SystemExit("native rustc does not fit the program store")
    target_name = "x86_64-sex-std.json"
    libdir = "/data/rustc/sysroot/lib/rustlib/x86_64-sex-std/lib"
    files = {
        "/data/rustc/sysroot/lib/rustlib/x86_64-sex-std/target.json": (ROOT / target_name).read_bytes(),
        f"{libdir}/{core[0].name}": core[0].read_bytes(),
        f"{libdir}/{builtins[0].name}": builtins[0].read_bytes(),
        f"{libdir}/{metadata[0].name}": metadata[0].read_bytes(),
        f"{libdir}/{metadata[1].name}": metadata[1].read_bytes(),
        "/data/rustc/hello.rs": SOURCE,
    }

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            data = files.get(self.path)
            if data is None:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *_args):
            pass

    class Server(http.server.ThreadingHTTPServer):
        daemon_threads = True

    server = Server(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    args.out.mkdir(parents=True, exist_ok=False)
    disk = args.out / "nvme.img"
    with disk.open("wb") as stream:
        stream.truncate(1024**3)
    install(disk, [("rustc", image)])
    os.environ["SEXOS_GATE_NIC"] = "-netdev user,id=n0 -device e1000e,netdev=n0"
    os.environ.setdefault("SEXOS_GATE_MEMORY", "4G")
    os.environ.setdefault("SEXOS_GATE_BOUND", "900")
    guest = boot(args.iso, disk, args.out, "rustc-no-std", "1280x800")
    try:
        text, qmp = guest["text"], guest["q"]
        guest["wait"](r"\[app.private.retired\] target=41 ", 0, 120)

        def line(command: str, pattern: str, timeout: int = 120):
            if len(command) >= 256:
                raise AssertionError(f"Spindle command too long: {len(command)}")
            guest["focus"](153)
            time.sleep(0.5)
            start = len(text())
            for char in command:
                qmp.cmd("send-key", {"keys": [{"type": "qcode", "data": key} for key in qcodes(char)], "hold-time": 40})
                time.sleep(0.03)
            qmp.key("ret")
            return guest["wait"](pattern, start, timeout), start

        # A blank disk has no /data; mkdir creates one level at a time.
        for directory in (
            "/data", "/data/rustc", "/data/rustc/tmp", "/data/rustc/sysroot", "/data/rustc/sysroot/lib",
            "/data/rustc/sysroot/lib/rustlib",
            "/data/rustc/sysroot/lib/rustlib/x86_64-sex-std", libdir,
        ):
            line(f"mkdir {directory}", r"\[spindle.fs.result\] kind=3 status=[03] ")
        for name, data in files.items():
            match, _ = line(
                f"fetch http://10.0.2.2:{server.server_address[1]}{name} {name}",
                r"\[spindle.fetch.line\] (Saved \d+ bytes|fetch: [^\n]*)",
                300,
            )
            if not match[1].startswith(f"Saved {len(data)} bytes"):
                raise AssertionError(f"{name}: {match[1]}")
        sysroot_loaded, sysroot_start = line(
            "run rustc --print=sysroot",
            r"\[app.program.loaded\] target=(\d+) task=(\d+) bytes=(\d+) ",
            180,
        )
        sysroot_exit = guest["wait"](
            rf"\[std.exit\] target={sysroot_loaded[1]} task={sysroot_loaded[2]} status=(\d+)\n|\[std.abort\]",
            sysroot_start,
            180,
        )
        sysroot_output = re.findall(r"\[std.out\] ([^\n]*)", text()[sysroot_start:])
        if sysroot_exit[1] != "0" or "/sysroot" not in sysroot_output:
            raise AssertionError(f"native sysroot discovery failed: {sysroot_exit[1]}, {sysroot_output!r}")
        command = (
            "run rustc --edition=2024 --crate-type=lib --emit=obj "
            "--target x86_64-sex-std "
            "-o /hello.o /hello.rs"
        )
        loaded, start = line(command, r"\[app.program.loaded\] target=(\d+) task=(\d+) bytes=(\d+) ", 180)
        exit_match = guest["wait"](
            rf"\[std.exit\] target={loaded[1]} task={loaded[2]} status=(\d+)\n|\[std.abort\]",
            start,
            600,
        )
        output = text()[start:]
        if exit_match[1] != "0":
            errors = re.findall(r"\[std.err\] ([^\n]*)", output)
            raise AssertionError(f"native no_std compile exited {exit_match[1]}: {errors[-20:]!r}")
        object_receipt, _ = line(
            "sum /data/rustc/hello.o",
            r"\[spindle.fs.line\] (\d+) bytes, fnv ([0-9a-f]{16})",
            120,
        )
        if int(object_receipt[1]) == 0:
            raise AssertionError("native compiler emitted an empty object")
        result = {
            "ok": True,
            "rustc_sha256": hashlib.sha256(image).hexdigest(),
            "core_sha256": hashlib.sha256(files[f"{libdir}/{core[0].name}"]).hexdigest(),
            "builtins_sha256": hashlib.sha256(files[f"{libdir}/{builtins[0].name}"]).hexdigest(),
            "source_sha256": hashlib.sha256(SOURCE).hexdigest(),
            "sysroot": "/sysroot",
            "target": int(loaded[1]),
            "task": int(loaded[2]),
            "exit_status": int(exit_match[1]),
            "object_bytes": int(object_receipt[1]),
            "object_fnv": object_receipt[2],
            "command": command,
        }
    finally:
        guest["stop"]()
        server.shutdown()
    extractor = args.out / "sexfs-extract"
    subprocess.run(
        ["rustc", "--edition=2021", "-O", "-A", "dead_code", "-A", "unused_attributes",
         "-A", "private_interfaces", str(ROOT / "scripts/sexfs_extract.rs"), "-o", str(extractor)],
        check=True,
    )
    obj = args.out / "hello.o"
    subprocess.run([str(extractor), str(disk), "/data/rustc/hello.o", str(obj)], check=True)
    body = obj.read_bytes()
    symbols = subprocess.check_output(["llvm-nm", str(obj)], text=True)
    if len(body) != result["object_bytes"] or body[:4] != b"\x7fELF" or not re.search(r"\bT answer\b", symbols):
        raise AssertionError("guest object extraction failed size, ELF, or answer symbol check")
    result["object_sha256"] = hashlib.sha256(body).hexdigest()
    (args.out / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
