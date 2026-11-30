#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""QEMU gate for native `cargo` on SexOS (`x86_64-sex-std.json`, Path B6):

1. Installs `cargo` (built by `scripts/selfbuild/build_cargo.sh`) into the SexOS program
   store (and optional `--rustc` from Path B3 into the store or `/bin/rustc`).
2. Stages a vendored workspace bundle (from `scripts/selfbuild/bundle_source.py` or the
   compact vendored fixture used by default) under `/data/cargo/bundle` and
   a sparse-registry consumer workspace under `/data/cargo/netpkg`.
3. Runs on SexOS:
   * `run cargo -vV`: verifies version banner, pure-Rust HTTP/TLS backend lines, `status=0`.
   * `run cargo metadata --offline --format-version 1 --manifest-path /bundle/Cargo.toml`:
     verifies manifest, `Cargo.lock`, `.cargo/config.toml` vendored directory source,
     advisory `FileLock`, and clean exit `status=0` with the B3 native rustc available.
   * `run +net cargo fetch --manifest-path /netpkg/Cargo.toml`: fetches `config.json`,
     sparse index entry, and `.crate` tarball over `std::net::TcpStream` from this host's
     RFC 2789 sparse HTTP registry, verifies SHA-256, unpacks with pure-Rust `zlib-rs` +
     `tar`, atomically renames via `sex_std::fs::rename`, and exits `status=0`.
   * `run cargo build --offline --manifest-path /bundle/Cargo.toml` drives B3's
     `rustc` on SexOS to `status=0`. Full mode requires `--rustc` because Cargo
     spawns `rustc -vV` even for `cargo metadata`; `--version-only` remains available
     before B3 is ready.
"""
import argparse
import gzip
import hashlib
import http.server
import io
import json
import os
import re
import shutil
import subprocess
import tarfile
import threading
import time
from pathlib import Path

from install_program import fits, install

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_CARGO = Path(os.environ.get("SEXOS_CARGO_BIN", "/tmp/sexos-cargo-out/cargo"))


def make_crate_tarball(name: str, version: str) -> tuple[bytes, str]:
    buf = io.BytesIO()
    with gzip.GzipFile(filename=f"{name}-{version}.tar", mode="wb", fileobj=buf, mtime=0) as gz:
        with tarfile.open(mode="w", fileobj=gz) as tf:
            files = {
                f"{name}-{version}/Cargo.toml": (
                    f'[package]\nname = "{name}"\nversion = "{version}"\nedition = "2021"\n'
                ).encode(),
                f"{name}-{version}/src/lib.rs": b"pub const ANSWER: u32 = 42;\n",
            }
            for rel, data in files.items():
                ti = tarfile.TarInfo(rel)
                ti.size = len(data)
                ti.mode = 0o644
                ti.mtime = 1700000000
                tf.addfile(ti, io.BytesIO(data))
    raw = buf.getvalue()
    return raw, hashlib.sha256(raw).hexdigest()


def make_vendored_fixture() -> dict[str, bytes]:
    dep_rs = b"pub fn message() -> &'static str { \"sexos-vendored-ok\" }\n"
    dep_toml = b'[package]\nname = "tinydep"\nversion = "0.1.0"\nedition = "2021"\n'
    cksum = json.dumps(
        {
            "files": {
                "Cargo.toml": hashlib.sha256(dep_toml).hexdigest(),
                "src/lib.rs": hashlib.sha256(dep_rs).hexdigest(),
            },
            "package": hashlib.sha256(dep_toml + dep_rs).hexdigest(),
        }
    ).encode()
    return {
        "/bundle/Cargo.toml": (
            b'[package]\nname = "sexos-offline-smoke"\nversion = "0.1.0"\nedition = "2021"\n\n'
            b'[dependencies]\ntinydep = "0.1.0"\n'
        ),
        "/bundle/Cargo.lock": (
            b"version = 3\n\n"
            b'[[package]]\nname = "sexos-offline-smoke"\nversion = "0.1.0"\n'
            b'dependencies = [\n "tinydep",\n]\n\n'
            b'[[package]]\nname = "tinydep"\nversion = "0.1.0"\n'
            b'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
            + f'checksum = "{hashlib.sha256(dep_toml + dep_rs).hexdigest()}"\n'.encode()
        ),
        "/bundle/.cargo/config.toml": (
            b'[source.crates-io]\nreplace-with = "vendored-sources"\n\n'
            b'[source.vendored-sources]\ndirectory = "vendor"\n'
        ),
        "/bundle/src/main.rs": b"fn main() { println!(\"{}\", tinydep::message()); }\n",
        "/bundle/vendor/tinydep-0.1.0/Cargo.toml": dep_toml,
        "/bundle/vendor/tinydep-0.1.0/src/lib.rs": dep_rs,
        "/bundle/vendor/tinydep-0.1.0/.cargo-checksum.json": cksum,
    }


def make_sparse_fixture(port: int) -> tuple[dict[str, bytes], dict[str, bytes]]:
    crate_bytes, cksum = make_crate_tarball("sparsedep", "0.1.0")
    index_line = (
        json.dumps(
            {
                "name": "sparsedep",
                "vers": "0.1.0",
                "deps": [],
                "cksum": cksum,
                "features": {},
                "yanked": False,
            }
        )
        + "\n"
    ).encode()
    config_json = json.dumps(
        {
            "dl": f"http://10.0.2.2:{port}/crates/{{crate}}/{{crate}}-{{version}}.crate",
            "api": f"http://10.0.2.2:{port}",
        }
    ).encode()
    http_routes = {
        "/index/config.json": config_json,
        "/index/sp/ar/sparsedep": index_line,
        "/crates/sparsedep/sparsedep-0.1.0.crate": crate_bytes,
    }
    disk_files = {
        "/netpkg/Cargo.toml": (
            b'[package]\nname = "sexos-sparse-smoke"\nversion = "0.1.0"\nedition = "2021"\n\n'
            b'[dependencies]\nsparsedep = { version = "0.1.0", registry = "local-sparse" }\n'
        ),
        "/netpkg/.cargo/config.toml": (
            f'[registries.local-sparse]\nindex = "sparse+http://10.0.2.2:{port}/index/"\n'.encode()
        ),
        "/netpkg/src/lib.rs": b"pub fn check() -> u32 { sparsedep::ANSWER }\n",
    }
    return http_routes, disk_files


KEYS = {" ": "spc", "/": "slash", ".": "dot", "-": "minus"}


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--iso", required=True, type=Path)
    p.add_argument("--source-disk", required=True, type=Path)
    p.add_argument("--out", required=True, type=Path)
    p.add_argument("--cargo", type=Path, default=DEFAULT_CARGO)
    p.add_argument("--rustc", type=Path, default=None)
    p.add_argument("--rustc-sysroot", type=Path, default=None, help="B3 stage1 sysroot containing core and compiler_builtins")
    p.add_argument(
        "--sysroot-owner", choices=("cargo", "rustc"), default="cargo",
        help="program folder holding /sysroot; use cargo with B1 shared-folder children, rustc for older images",
    )
    p.add_argument("--bundle-package", default=None, help="Optional in-tree package to bundle via bundle_source.py")
    p.add_argument("--version-only", action="store_true", help="Run only the native Cargo version smoke test")
    p.add_argument("--bare-store-only", action="store_true", help="Run Cargo without argv from the program store")
    p.add_argument("--reuse-staged", action="store_true", help="Reuse previously staged binaries and bundle files on the source disk")
    p.add_argument("--sparse-only", action="store_true", help="Skip offline build and probe sparse fetch independently")
    p.add_argument("--resolution", default="1280x800")
    a = p.parse_args()

    if not (a.version_only or a.bare_store_only) and a.rustc is None:
        raise SystemExit("full Cargo gate requires --rustc: cargo metadata spawns rustc -vV")
    if not (a.version_only or a.bare_store_only) and a.rustc_sysroot is None:
        raise SystemExit("full Cargo gate requires --rustc-sysroot for target.json and pinned rlibs")
    if a.reuse_staged and a.rustc_sysroot is not None and a.sysroot_owner == "cargo":
        marker = a.source_disk.with_name("cargo-stage.json")
        if not marker.is_file() or json.loads(marker.read_text()).get("sysroot_owner") != "cargo":
            raise SystemExit(
                "--reuse-staged with --sysroot-owner cargo requires a disk previously staged "
                "for Cargo's shared folder; use a blank source disk for the first B1 run"
            )

    if not a.cargo.exists():
        raise SystemExit(f"missing cargo ELF at {a.cargo}; build it with scripts/selfbuild/build_cargo.sh")
    cargo_bytes = a.cargo.read_bytes()
    assert cargo_bytes[:4] == b"\x7fELF", f"{a.cargo} is not an ELF binary"
    subprocess.run([sys_python(), str(ROOT / "scripts/key_bytes.py"), str(a.cargo)], check=True)

    # Runs with arguments must be launched from Files; the legacy program store
    # accepts only a bare name without argv. Stage Cargo at /bin/cargo first.
    served: dict[str, bytes] = {"/bin/cargo": cargo_bytes}
    store_programs = [("cargo", cargo_bytes)]
    sysroot_files: dict[str, bytes] = {}
    need_fetch_rustc = False
    if a.rustc is not None:
        rustc_bytes = a.rustc.read_bytes()
        assert rustc_bytes[:4] == b"\x7fELF", f"{a.rustc} is not an ELF binary"
        if fits(store_programs + [("rustc", rustc_bytes)]):
            store_programs.append(("rustc", rustc_bytes))
        else:
            served["/bin/rustc"] = rustc_bytes
            need_fetch_rustc = True

    if a.rustc_sysroot is not None:
        libs = a.rustc_sysroot / "lib/rustlib/x86_64-sex-std/lib"
        sysroot_root = f"/data/{a.sysroot_owner}/sysroot/lib/rustlib/x86_64-sex-std"
        libdir = f"{sysroot_root}/lib"
        for stem in ("core", "compiler_builtins"):
            found = list(libs.glob(f"lib{stem}-*.rlib"))
            if len(found) != 1 or not found[0].with_suffix(".rmeta").is_file():
                raise SystemExit(f"expected one {stem} rlib and matching rmeta in {libs}")
            for path in (found[0], found[0].with_suffix(".rmeta")):
                sysroot_files[f"{libdir}/{path.name}"] = path.read_bytes()
        sysroot_files[f"{sysroot_root}/target.json"] = (
            ROOT / "x86_64-sex-std.json"
        ).read_bytes()

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            body = served.get(self.path)
            if body is None:
                self.send_response(404)
                self.end_headers()
                return
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("ETag", f'"{hashlib.sha256(body).hexdigest()[:16]}"')
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_args):
            pass

    class QuietServer(http.server.ThreadingHTTPServer):
        daemon_threads = True

    server = QuietServer(("127.0.0.1", 0), Handler)
    port = server.server_address[1]
    threading.Thread(target=server.serve_forever, daemon=True).start()

    if a.bundle_package:
        bundle_dir = a.out / "bundle-src"
        subprocess.run(
            [sys_python(), str(ROOT / "scripts/selfbuild/bundle_source.py"), a.bundle_package, str(bundle_dir)],
            cwd=ROOT,
            check=True,
        )
        bundle_files = {
            "/bundle/" + p.relative_to(bundle_dir).as_posix(): p.read_bytes()
            for p in sorted(bundle_dir.rglob("*"))
            if p.is_file()
        }
    else:
        bundle_files = make_vendored_fixture()

    sparse_routes, netpkg_files = make_sparse_fixture(port)
    served.update(sparse_routes)
    for rel, content in {**bundle_files, **netpkg_files, **sysroot_files}.items():
        served["/stage" + rel] = content

    os.environ["SEXOS_GATE_NIC"] = "-netdev user,id=n0 -device e1000e,netdev=n0"
    os.environ.setdefault("SEXOS_GATE_BOUND", "2400")
    os.environ.setdefault("SEXOS_GATE_MEMORY", "4G")
    from quil_autosave_gate import boot

    surface_map = {
        int(t): int(s)
        for t, s in re.findall(
            r"app: App::Program, ordinal: \d+, target: (\d+), surface: (\d+)",
            (ROOT / "crates/sex-pdx/src/app_catalog.rs").read_text(),
        )
    }

    a.out.mkdir(parents=True, exist_ok=True)
    disk = a.out / "nvme.img"
    shutil.copyfile(a.source_disk, disk)
    with disk.open("r+b") as f:
        f.truncate(max(f.seek(0, 2), 2 * 1024**3))
    install(disk, store_programs)

    g = boot(a.iso, disk, a.out, "cargo-sexos", a.resolution)
    t = g["text"]
    q = g["q"]

    def send_keys(line: str):
        for ch in line:
            if ch == "+":
                q.cmd("send-key", {"keys": [{"type": "qcode", "data": "shift"}, {"type": "qcode", "data": "equal"}], "hold-time": 80})
            elif ch == ":":
                q.cmd("send-key", {"keys": [{"type": "qcode", "data": "shift"}, {"type": "qcode", "data": "semicolon"}], "hold-time": 80})
            elif ch == "_":
                q.cmd("send-key", {"keys": [{"type": "qcode", "data": "shift"}, {"type": "qcode", "data": "minus"}], "hold-time": 80})
            elif ch.isupper():
                q.cmd("send-key", {"keys": [{"type": "qcode", "data": "shift"}, {"type": "qcode", "data": ch.lower()}], "hold-time": 80})
            else:
                q.key(KEYS.get(ch, ch))
            time.sleep(0.05)

    def spindle(cmd: str):
        g["focus"](153)
        time.sleep(0.5)
        send_keys(cmd)
        q.key("ret")

    def close_run(target: int, task: int):
        s = len(t())
        g["focus"](surface_map[target])
        time.sleep(0.5)
        q.key("f11")
        g["wait"](rf"\[app\.private\.retired\] target={target} task={task} ", s, 180)

    def run_cargo(cmd: str, timeout: int) -> tuple[int, int, int, int]:
        """Wait for Cargo's exit, not a child rustc exit on the same serial stream."""
        start = len(t())
        spindle(cmd)
        loaded = g["wait"](
            rf"\[app\.program\.loaded\] target=(\d+) task=(\d+) bytes={len(cargo_bytes)} ",
            start,
            300,
        )
        target, task = int(loaded[1]), int(loaded[2])
        exited = g["wait"](
            rf"\[std\.exit\] target={target} task={task} status=(\d+)\n",
            start,
            timeout,
        )
        return start, target, task, int(exited[1])

    try:
        g["wait"](r"\[app.private.retired\] target=41 ", 0, 120)
        time.sleep(2)

        if a.bare_store_only:
            s = len(t())
            spindle("run cargo")
            e = g["wait"](r"\[std\.exit\] target=(\d+) task=(\d+) status=(\d+)\n", s, 300)
            chunk = t()[s:]
            assert "[std.out]" in chunk or "[std.err]" in chunk, "Cargo produced no std output"
            print({"ok": True, "bare_store_only": True, "exit_status": int(e[3])})
            return

        # Even on a reused disk, refresh Cargo so a newly rebuilt patch is
        # the program under test rather than the binary from the prior gate.
        s = len(t())
        spindle(f"fetch http://10.0.2.2:{port}/bin/cargo /bin/cargo")
        m = g["wait"](r"\[spindle.fetch.line\] (Saved \d+ bytes|fetch: [^\n]*)", s, 900)
        assert m[1].startswith("Saved"), m[1]

        if need_fetch_rustc and not a.reuse_staged:
            s = len(t())
            spindle(f"fetch http://10.0.2.2:{port}/bin/rustc /bin/rustc")
            m = g["wait"](r"\[spindle.fetch.line\] (Saved \d+ bytes|fetch: [^\n]*)", s, 900)
            assert m[1].startswith("Saved"), m[1]

        if a.version_only:
            s = len(t())
            spindle("run cargo -vV")
            g["wait"](r"\[std\.out\] cargo 1\.99\.0", s, 300)
            g["wait"](r"\[std\.out\] tls-backend: sex-tls/rustls", s, 120)
            g["wait"](r"\[std\.exit\] target=(\d+) task=(\d+) status=0\n", s, 120)
            print({"ok": True, "version_only": True})
            return

        # Stage Cargo's workspace and the compiler's /sysroot. B1 shared
        # children see Cargo's program folder as `/`, so its sysroot belongs
        # under /data/cargo; older private-folder children need /data/rustc.
        dirs_created: set[str] = set()
        staged_files = (
            {"/netpkg/.cargo/config.toml": netpkg_files["/netpkg/.cargo/config.toml"]}
            if a.reuse_staged else {**bundle_files, **netpkg_files, **sysroot_files}
        )
        for rel in sorted(staged_files):
            dst = rel if rel.startswith("/data/") else "/data/cargo" + rel
            parts = dst.strip("/").split("/")[:-1]
            cur = ""
            for comp in parts:
                cur += "/" + comp
                if cur not in dirs_created and not a.reuse_staged:
                    s = len(t())
                    spindle(f"mkdir {cur}")
                    g["wait"](r"\[spindle.fs.result\] kind=3 ", s, 60)
                    dirs_created.add(cur)
            s = len(t())
            spindle(f"fetch http://10.0.2.2:{port}/stage{rel} {dst}")
            m = g["wait"](r"\[spindle.fetch.line\] (Saved \d+ bytes|fetch: [^\n]*)", s, 240)
            assert m[1].startswith("Saved"), f"{dst}: {m[1]}"
        (a.out / "cargo-stage.json").write_text(json.dumps({"sysroot_owner": a.sysroot_owner}))

        # 1. `cargo -vV`
        s, target, task, status = run_cargo("run cargo -vV", 300)
        assert status == 0, f"cargo -vV exited {status}"
        g["wait"](r"\[std\.out\] cargo 1\.99\.0", s, 300)
        g["wait"](r"\[std\.out\] tls-backend: sex-tls/rustls", s, 120)
        close_run(target, task)

        # 2. `cargo metadata --offline`
        s, target, task, status = run_cargo(
            "run cargo metadata --offline --locked --format-version 1 --manifest-path /bundle/Cargo.toml --config /bundle/.cargo/config.toml",
            600,
        )
        assert status == 0, f"cargo metadata exited {status}: {t()[s:][-2000:]}"
        assert '"packages":[' in t()[s:], "cargo metadata did not emit package graph JSON"
        close_run(target, task)

        # 3. `cargo build --offline`; keep this independent of sparse fetch.
        if not a.sparse_only:
            s, target, task, status = run_cargo(
                "run cargo build --offline --locked --manifest-path /bundle/Cargo.toml --config /bundle/.cargo/config.toml",
                1800,
            )
            assert status == 0, f"cargo build exited {status}: {t()[s:][-2000:]}"
            time.sleep(1)
            q.cmd("screendump", {"filename": str(a.out / "cargo-build.ppm")})
            close_run(target, task)

        # 4. `run +net cargo fetch` against live sparse HTTP registry
        s, target, task, status = run_cargo(
            "run +net cargo fetch --manifest-path /netpkg/Cargo.toml --config /netpkg/.cargo/config.toml",
            600,
        )
        assert status == 0, f"cargo fetch exited {status}: {t()[s:][-2000:]}"
        close_run(target, task)

        full_log = t()
        assert "KERNEL PANIC" not in full_log
        assert "[std.abort]" not in full_log
        assert "KERNEL PAGE FAULT" not in full_log
        print({"ok": True, "with_rustc": a.rustc is not None})
    finally:
        g["stop"]()


def sys_python() -> str:
    return os.environ.get("PYTHON", "python3")


if __name__ == "__main__":
    main()
