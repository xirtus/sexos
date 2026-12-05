#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Native cargo drives native rustc: `cargo build --offline` of a small crate on SexOS.

The crate is a `no_std` library with no dependencies, so the run needs no linker and no
registry: it proves the cargo side of a build (manifest and config loading, the
`rustc -vV` and target-info probes over pipes, the job queue, JSON diagnostics read
from the child, fingerprints and file times) and that rustc started by cargo shares
cargo's folder. A second run must find the crate fresh.

rustc sits in the program store as in the other rustc gates; cargo is fetched into
/bin (together they are over the store's 63 MiB).
"""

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

MANIFEST = b'[package]\nname = "hello"\nversion = "0.1.0"\nedition = "2024"\n\n[lib]\npath = "lib.rs"\n'
SOURCE = b'#![no_std]\n#[unsafe(no_mangle)] pub extern "C" fn answer() -> u32 { 42 }\n'
# A SexOS program sees its own folder as `/`: cargo's is /data/cargo, and the rustc it
# starts shares it, so the compiler's default sysroot `/sysroot` is /data/cargo/sysroot.
HOME = "/data/cargo"
ARTIFACT = "/hello/target/x86_64-sex-std/release/libhello.rlib"


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--iso", required=True, type=Path)
    parser.add_argument("--rustc", required=True, type=Path)
    parser.add_argument("--cargo", required=True, type=Path)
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
    rustc = args.rustc.read_bytes()
    cargo = args.cargo.read_bytes()
    if rustc[:4] != b"\x7fELF" or not fits([("rustc", rustc)]):
        raise SystemExit("native rustc does not fit the program store")
    if cargo[:4] != b"\x7fELF":
        raise SystemExit("native cargo is not an ELF")
    libdir = f"{HOME}/sysroot/lib/rustlib/x86_64-sex-std/lib"
    files = {
        "/bin/cargo": cargo,
        f"{HOME}/sysroot/lib/rustlib/x86_64-sex-std/target.json": (ROOT / "x86_64-sex-std.json").read_bytes(),
        f"{libdir}/{core[0].name}": core[0].read_bytes(),
        f"{libdir}/{builtins[0].name}": builtins[0].read_bytes(),
        f"{libdir}/{metadata[0].name}": metadata[0].read_bytes(),
        f"{libdir}/{metadata[1].name}": metadata[1].read_bytes(),
        f"{HOME}/hello/Cargo.toml": MANIFEST,
        f"{HOME}/hello/lib.rs": SOURCE,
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
    install(disk, [("rustc", rustc)])
    os.environ["SEXOS_GATE_NIC"] = "-netdev user,id=n0 -device e1000e,netdev=n0"
    os.environ.setdefault("SEXOS_GATE_MEMORY", "4G")
    os.environ.setdefault("SEXOS_GATE_BOUND", "1500")
    guest = boot(args.iso, disk, args.out, "cargo-build", "1280x800")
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
            "/bin", "/data", HOME, f"{HOME}/tmp", f"{HOME}/home", f"{HOME}/hello", f"{HOME}/sysroot",
            f"{HOME}/sysroot/lib", f"{HOME}/sysroot/lib/rustlib",
            f"{HOME}/sysroot/lib/rustlib/x86_64-sex-std", libdir,
        ):
            line(f"mkdir {directory}", r"\[spindle.fs.result\] kind=3 status=[03] ")
        for name, data in files.items():
            match, _ = line(
                f"fetch http://10.0.2.2:{server.server_address[1]}{name} {name}",
                r"\[spindle.fetch.line\] (Saved \d+ bytes|fetch: [^\n]*)",
                600,
            )
            if not match[1].startswith(f"Saved {len(data)} bytes"):
                raise AssertionError(f"{name}: {match[1]}")

        command = "run cargo build --offline --release --target x86_64-sex-std --manifest-path /hello/Cargo.toml"

        def build() -> tuple[list[str], int, int]:
            loaded, start = line(
                command, rf"\[app.program.loaded\] target=(\d+) task=(\d+) bytes={len(cargo)} ", 180
            )
            exited = guest["wait"](
                rf"\[std.exit\] target={loaded[1]} task={loaded[2]} status=(\d+)\n|\[std.abort\]", start, 900
            )
            errors = re.findall(r"\[std.err\] ([^\n]*)", text()[start:])
            if exited[1] != "0":
                raise AssertionError(f"native cargo build exited {exited[1]}: {errors[-30:]!r}")
            return errors, int(loaded[1]), int(loaded[2])

        first, target, task = build()
        if not any("Compiling hello v0.1.0" in entry for entry in first) or not any("Finished" in entry for entry in first):
            raise AssertionError(f"first build did not compile and finish: {first[-30:]!r}")
        receipt, _ = line(
            f"sum {HOME}{ARTIFACT}", r"\[spindle.fs.line\] (\d+) bytes, fnv ([0-9a-f]{16})", 120
        )
        if int(receipt[1]) == 0:
            raise AssertionError("native cargo left an empty library")
        second, _, _ = build()
        if any("Compiling" in entry for entry in second) or not any("Finished" in entry for entry in second):
            raise AssertionError(f"second build was not fresh: {second[-30:]!r}")
        result = {
            "ok": True,
            "cargo_sha256": hashlib.sha256(cargo).hexdigest(),
            "rustc_sha256": hashlib.sha256(rustc).hexdigest(),
            "command": command,
            "target": target,
            "task": task,
            "first_build": first[-10:],
            "second_build": second[-10:],
            "library_bytes": int(receipt[1]),
            "library_fnv": receipt[2],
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
    library = args.out / "libhello.rlib"
    subprocess.run([str(extractor), str(disk), f"{HOME}{ARTIFACT}", str(library)], check=True)
    body = library.read_bytes()
    symbols = subprocess.run(["llvm-nm", str(library)], capture_output=True, text=True).stdout
    if len(body) != result["library_bytes"] or body[:8] != b"!<arch>\n" or not re.search(r"\bT answer\b", symbols):
        raise AssertionError("guest library extraction failed size, archive, or answer symbol check")
    result["library_sha256"] = hashlib.sha256(body).hexdigest()
    (args.out / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
