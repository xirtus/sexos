#!/usr/bin/env python3
"""Runs tools/bench/linux/bench.c under QEMU KVM (-cpu host) against the runner's
Ubuntu kernel, 3 cold boots each at 1 core and 4 cores, and writes structured
<out>/linux-1core-<n>/bench.json and <out>/linux-4core-<n>/bench.json files for
scripts/bench_median.py to aggregate into the SexOS vs Linux scoreboard."""
import argparse
import glob
import json
import os
import platform
import re
import shutil
import signal
import subprocess
import tempfile
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent


def find_kernel(explicit=None):
    if explicit:
        p = Path(explicit)
        return p if p.is_file() and os.access(p, os.R_OK) else None
    rel = platform.release()
    candidates = [Path(f"/boot/vmlinuz-{rel}")]
    candidates.extend(sorted((Path(p) for p in glob.glob("/boot/vmlinuz-*")), reverse=True))
    for c in candidates:
        if c.is_file() and os.access(c, os.R_OK):
            return c
    return None


def find_nvme_mods(explicit=None):
    if explicit:
        p = Path(explicit)
        return p if p.is_dir() else None
    rel = platform.release()
    for sub in ("kernel/drivers/nvme/host", "kernel/drivers/nvme"):
        p = Path(f"/lib/modules/{rel}/{sub}")
        if p.is_dir():
            return p
    return None


def parse_linux_bench_output(text, boot_to_init_ms=None):
    """Parses [bench], [bench.metric], [bench.tcp], and [bench.idle] lines emitted by bench.c."""
    out = {}
    for name, cycles in re.findall(r"\[bench\] name=(\w+) ops=\d+ cycles=(\d+)", text):
        out[name] = int(cycles)
    for name, val in re.findall(r"\[bench\.metric\] name=(\w+) value=(\d+)", text):
        iv = int(val)
        if name.endswith("_ms_x100"):
            out[name[:-5]] = round(iv / 100.0, 2)
        else:
            out[name] = iv
    tcp = re.search(r"\[bench\.tcp\] bytes=(\d+) elapsed_ms=(\d+) mib_s_x100=(\d+)", text)
    if tcp:
        out["tcp_loopback_bytes"] = int(tcp.group(1))
        out["tcp_loopback_ms"] = int(tcp.group(2))
        out["tcp_loopback_mib_s"] = round(int(tcp.group(3)) / 100.0, 2)
    idle = re.search(r"\[bench\.idle\] elapsed_ms=(\d+) intr_delta=(\d+) wakeups_per_s_x100=(\d+)", text)
    if idle:
        out["idle_elapsed_ms"] = int(idle.group(1))
        out["idle_intr_delta"] = int(idle.group(2))
        out["idle_wakeups_per_s"] = round(int(idle.group(3)) / 100.0, 2)
    if boot_to_init_ms is not None:
        out["boot_to_init_ms"] = round(float(boot_to_init_ms), 1)
    return out


def build_initrd(work_dir, mods_dir=None):
    init_bin = work_dir / "init"
    subprocess.run(
        ["gcc", "-O2", "-Wall", "-static", "-pthread", "-o", str(init_bin), str(HERE / "bench.c")],
        check=True,
    )
    root = work_dir / "root"
    for sub in ("dev", "tmp", "proc"):
        (root / sub).mkdir(parents=True, exist_ok=True)
    shutil.copy2(init_bin, root / "init")
    if mods_dir and Path(mods_dir).is_dir():
        mod_dst = root / "mods"
        mod_dst.mkdir(parents=True, exist_ok=True)
        for mod in ("nvme-keyring", "nvme-auth", "nvme-core", "nvme"):
            raw = Path(mods_dir) / f"{mod}.ko"
            zst = Path(mods_dir) / f"{mod}.ko.zst"
            xz = Path(mods_dir) / f"{mod}.ko.xz"
            if raw.is_file():
                shutil.copy2(raw, mod_dst / f"{mod}.ko")
            elif zst.is_file() and shutil.which("zstd"):
                with open(mod_dst / f"{mod}.ko", "wb") as f:
                    subprocess.run(["zstd", "-dc", str(zst)], stdout=f, check=True)
            elif xz.is_file() and shutil.which("xz"):
                with open(mod_dst / f"{mod}.ko", "wb") as f:
                    subprocess.run(["xz", "-dc", str(xz)], stdout=f, check=True)
    initrd = work_dir / "initrd"
    with open(initrd, "wb") as f:
        p1 = subprocess.Popen(["find", "."], cwd=root, stdout=subprocess.PIPE)
        p2 = subprocess.Popen(["cpio", "-o", "-H", "newc", "--quiet"], cwd=root, stdin=p1.stdout, stdout=f)
        p1.stdout.close()
        assert p2.wait() == 0 and p1.wait() == 0
    return initrd


def run_once(kernel, initrd, disk, cores, accel, timeout_s=300):
    cpu_args = ["-cpu", "host"] if accel == "kvm" else ["-cpu", "max,+pku"]
    accel_args = ["-accel", "kvm"] if accel == "kvm" else (["-accel", "tcg,thread=multi"] if cores != 1 else [])
    cmd = [
        "qemu-system-x86_64",
        "-M", "q35",
        *cpu_args,
        "-smp", str(cores),
        *accel_args,
        "-m", "512M",
        "-kernel", str(kernel),
        "-initrd", str(initrd),
        "-append", "console=ttyS0 quiet panic=-1",
        "-drive", f"if=none,id=nvm,file={disk},format=raw",
        "-device", "nvme,serial=bench,drive=nvm",
        "-display", "none",
        "-serial", "stdio",
        "-no-reboot",
    ]
    t0 = time.monotonic()
    boot_ms = None
    entry_ms = None
    lines = []
    proc = subprocess.Popen(
        cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace", start_new_session=True
    )

    def kill_guest():
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass

    # The watchdog runs on its own thread, so a guest that hangs without printing is still killed.
    timed_out = threading.Event()

    def on_timeout():
        timed_out.set()
        kill_guest()

    watchdog = threading.Timer(timeout_s, on_timeout)
    watchdog.daemon = True
    watchdog.start()
    try:
        assert proc.stdout is not None
        for line in proc.stdout:
            lines.append(line)
            now_ms = (time.monotonic() - t0) * 1000.0
            if entry_ms is None and "[bench.init_entry]" in line:
                entry_ms = now_ms
            if boot_ms is None and "[bench] name=boot_to_init" in line:
                boot_ms = now_ms
        proc.wait(timeout=30)
    finally:
        watchdog.cancel()
        if proc.poll() is None:
            kill_guest()
            proc.wait()
    if timed_out.is_set():
        raise TimeoutError("Linux bench guest timed out")
    if entry_ms is not None:
        boot_ms = entry_ms
    text = "".join(lines)
    if "[bench.done]" not in text:
        raise RuntimeError(f"Linux bench did not finish cleanly:\n{text[-2000:]}")
    return text, boot_ms


def main():
    p = argparse.ArgumentParser(description="Run Linux KVM baseline benchmarks for the SexOS vs Linux scoreboard.")
    p.add_argument("--out", required=True, type=Path)
    p.add_argument("--kernel", type=Path, default=None)
    p.add_argument("--mods", type=Path, default=None)
    p.add_argument("--runs", type=int, default=3)
    p.add_argument("--cores", default="1,4", help="Comma-separated core counts (default: 1,4)")
    p.add_argument("--accel", choices=("kvm", "tcg", "auto"), default="kvm")
    a = p.parse_args()

    accel = a.accel if a.accel != "auto" else ("kvm" if os.access("/dev/kvm", os.R_OK | os.W_OK) else "tcg")
    if accel == "kvm" and not os.access("/dev/kvm", os.R_OK | os.W_OK):
        print("[bench.linux] no usable /dev/kvm; skipped")
        return 0

    kernel = find_kernel(a.kernel)
    if kernel is None:
        print("[bench.linux] no readable /boot/vmlinuz-* kernel image; skipped")
        return 0

    mods = find_nvme_mods(a.mods)
    a.out.mkdir(parents=True, exist_ok=True)
    core_list = [int(c.strip()) for c in a.cores.split(",") if c.strip()]

    with tempfile.TemporaryDirectory(prefix="sexos-linux-bench-") as tmp:
        work = Path(tmp)
        initrd = build_initrd(work, mods)
        disk = work / "disk.img"
        with open(disk, "wb") as f:
            f.truncate(1024 * 1024 * 1024)

        for cores in core_list:
            for run in range(1, a.runs + 1):
                text, boot_ms = run_once(kernel, initrd, disk, cores, accel)
                parsed = parse_linux_bench_output(text, boot_to_init_ms=boot_ms)
                run_dir = a.out / f"linux-{cores}core-{run}"
                run_dir.mkdir(parents=True, exist_ok=True)
                (run_dir / "serial.log").write_text(text)
                record = {
                    "os": "linux",
                    "kernel": kernel.name,
                    "accel": accel,
                    "cpu": "host" if accel == "kvm" else "max,+pku",
                    "cores": str(cores),
                    **parsed,
                }
                (run_dir / "bench.json").write_text(json.dumps(record, indent=1))
                print(f"[bench.linux] cores={cores} run={run} " + json.dumps(parsed), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
