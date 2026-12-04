#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""QEMU runtime gate for LLVM 22.1.8 & Clang on SexOS (x86_64-sex-std.json):

1. `run clang --version`: standalone Clang 22.1.8 driver run in its own SexOS window.
2. `run llvm-ar --version`: standalone llvm-ar 22.1.8 run in its own SexOS window.
3. `run clangprobe`: capability-granted build workspace (`@/data/clangprobe/work`) that
   invokes `clang` and `llvm-ar` via `std::process::Command::current_dir("work")`:
   - `clang --version`
   - `clang -std=c11 -O2 -c test.c -o test.o` (C11 frontend + X86 backend in-process)
   - `clang -c asm.S -o asm.o` (C preprocessor `-cc1 -E` + integrated x86_64 GAS `-cc1as` in-process)
   - `clang --driver-mode=g++ -std=c++20 -fno-exceptions -fno-rtti -O2 -c plus.cpp -o plus.o` (C++20)
   - `llvm-ar crs libtest.a test.o asm.o plus.o` (archive creation + symbol table index)
   - `llvm-ar t libtest.a` (archive member listing)
"""
import argparse, os, re, shutil, time
from pathlib import Path
from install_program import install
import key_bytes

os.environ.setdefault("SEXOS_GATE_BOUND", "1200")
os.environ.setdefault("SEXOS_GATE_MEMORY", "1024M")

from quil_autosave_gate import boot

ROOT = Path(__file__).resolve().parents[1]
MAX_PROGRAM_BYTES = 64 * 1024 * 1024
SURFACE = {
    int(a): int(b)
    for a, b in re.findall(
        r"app: App::Program, ordinal: \d+, target: (\d+), surface: (\d+)",
        (ROOT / "crates/sex-pdx/src/app_catalog.rs").read_text(),
    )
}


def load_program(name: str, llvm_out: Path) -> bytes:
    candidates = [
        llvm_out / "bin" / name,
        ROOT / "iso_root" / "programs" / name,
    ]
    for path in candidates:
        if path.is_file():
            hits = key_bytes.scan(str(path))
            if hits:
                raise SystemExit(f"{path} contains refused key bytes: {hits[:5]}")
            data = path.read_bytes()
            assert data[:4] == b"\x7fELF", f"{path} is not an ELF binary"
            assert len(data) <= MAX_PROGRAM_BYTES, (
                f"{path} ({len(data)} bytes) exceeds 64 MiB SexOS program limit"
            )
            return data
    raise SystemExit(
        f"missing SexOS binary '{name}'; run `bash scripts/selfbuild/build_llvm_sexos.sh` first"
    )


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--iso", required=True, type=Path)
    p.add_argument("--source-disk", required=True, type=Path)
    p.add_argument("--out", required=True, type=Path)
    p.add_argument(
        "--llvm-out",
        type=Path,
        default=Path(os.environ.get("SEXOS_LLVM_OUT_DIR", "/tmp/sexos-llvm-out")),
    )
    p.add_argument("--resolution", default="1280x800")
    a = p.parse_args()

    elfs = [(n, load_program(n, a.llvm_out)) for n in ("clang", "llvm-ar", "clangprobe")]
    sizes = {n: len(b) for n, b in elfs}

    a.out.mkdir(parents=True, exist_ok=True)
    disk = a.out / "nvme.img"
    shutil.copyfile(a.source_disk, disk)
    install(disk, elfs)

    g = boot(a.iso, disk, a.out, "clang-sexos", a.resolution)
    t = g["text"]
    q = g["q"]

    def run_cmd(line: str):
        g["focus"](153)
        time.sleep(0.5)
        for k in line:
            if k == "-":
                q.key("minus")
            elif k == " ":
                q.key("spc")
            elif k == ".":
                q.key("dot")
            else:
                q.key(k)
            time.sleep(0.05)
        q.key("ret")

    def close_win(target: int, task: int):
        s = len(t())
        g["focus"](SURFACE[target])
        time.sleep(0.5)
        q.key("f11")
        g["wait"](rf"\[app\.private\.retired\] target={target} task={task} ", s, 180)

    try:
        g["wait"](r"\[app.private.retired\] target=41 ", 0, 180)
        receipts = {}

        # 1. Direct windowed `run clang --version`
        s = len(t())
        run_cmd("run clang --version")
        ver_m = g["wait"](r"\[std\.out\] [^\n]*clang version 22\.1\.8[^\n]*\n", s, 600)
        ex_m = g["wait"](r"\[std\.exit\] target=(\d+) task=(\d+) status=0\n", s, 120)
        g["wait"](rf"\[display.text.committed\] target={ex_m[1]} ", 0, 60)
        time.sleep(0.5)
        q.cmd("screendump", {"filename": str(a.out / "clang-version.ppm")})
        close_win(int(ex_m[1]), int(ex_m[2]))
        receipts["clang_version"] = ver_m[0].strip()

        # 2. Direct windowed `run llvm-ar --version`
        s = len(t())
        run_cmd("run llvm-ar --version")
        ar_m = g["wait"](r"\[std\.out\] [^\n]*LLVM version 22\.1\.8[^\n]*\n", s, 300)
        ex_ar = g["wait"](r"\[std\.exit\] target=(\d+) task=(\d+) status=0\n", s, 120)
        close_win(int(ex_ar[1]), int(ex_ar[2]))
        receipts["llvm_ar_version"] = ar_m[0].strip()

        # 3. Full end-to-end compilation & archiving pipeline via `clangprobe`
        s = len(t())
        run_cmd("run clangprobe")
        for check_name in (
            "clang-version",
            "clang-c11-obj",
            "clang-gas-asm-obj",
            "clang-cxx20-obj",
            "llvm-ar-pack",
            "llvm-ar-table",
        ):
            g["wait"](rf"\[clangprobe\.check\] ok {re.escape(check_name)}:", s, 600)

        score = g["wait"](r"\[clangprobe\.(ok|fail)\] passed=(\d+)/(\d+)\n", s, 300)
        if score[1] != "ok" or score[2] != score[3] or int(score[3]) < 6:
            raise AssertionError(f"clangprobe failed: {score[0]}\n{t()[s:]}")

        # clangprobe launches several children; only the std.exit after its
        # aggregate score belongs to the probe itself.
        after_score = s + score.end()
        ex_p = g["wait"](r"\[std\.exit\] target=(\d+) task=(\d+) status=0\n", after_score, 120)
        g["wait"](rf"\[display.text.committed\] target={ex_p[1]} ", after_score, 60)
        time.sleep(0.5)
        q.cmd("screendump", {"filename": str(a.out / "clangprobe.ppm")})
        close_win(int(ex_p[1]), int(ex_p[2]))
        receipts["clangprobe_passed"] = f"{score[2]}/{score[3]}"

        full_log = t()
        for bad in ("KERNEL PANIC", "[std.abort]", "KERNEL PAGE FAULT"):
            assert bad not in full_log, f"unexpected fault marker in serial log: {bad}"

        print({"ok": True, "sizes_bytes": sizes, "receipts": receipts})
    finally:
        g["stop"]()


if __name__ == "__main__":
    main()
