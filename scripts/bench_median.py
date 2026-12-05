#!/usr/bin/env python3
"""Aggregates repeated benchmark runs (median of 3) and formats the SexOS vs Linux
KVM (-cpu host) scoreboard Markdown table.

Each run directory under <root> is named <config>-<n> and holds bench.json written by
scripts/program_bench_gate.py (e.g. 1core-pku-1, 1core-nopku-1, 4core-nopku-1) or
tools/bench/linux/run_kvm.py (e.g. linux-1core-1, linux-4core-1).
"""
import argparse
import json
import os
import re
import statistics
import sys
from pathlib import Path


def _is_num(v):
    return isinstance(v, (int, float)) and not isinstance(v, bool)


def medians(root):
    groups = {}
    for f in sorted(Path(root).glob("*/bench.json")):
        groups.setdefault(f.parent.name.rsplit("-", 1)[0], []).append(json.loads(f.read_text()))
    out = {}
    for name, runs in groups.items():
        # Include numeric keys present in every run of this group.
        keys = []
        for k, v in runs[0].items():
            if _is_num(v) and all(k in r and _is_num(r[k]) for r in runs):
                keys.append(k)
        row = {"runs": len(runs)}
        spread = {}
        for k in keys:
            vals = [r[k] for r in runs]
            med = statistics.median(vals)
            if all(isinstance(v, int) for v in vals):
                row[k] = int(med)
            else:
                row[k] = round(float(med), 2)
            spread[k] = [min(vals), max(vals)]
        row["spread"] = spread
        # Preserve string metadata like kernel name when present.
        for meta_key in ("kernel", "cpu", "accel"):
            if meta_key in runs[0] and isinstance(runs[0][meta_key], str):
                row[meta_key] = runs[0][meta_key]
        out[name] = row
    return out


def _detect_host_cpu():
    try:
        m = re.search(r"^model name\s*:\s*(.+)$", Path("/proc/cpuinfo").read_text(), re.M)
        if m:
            return m.group(1).strip()
    except OSError:
        pass
    return "unknown"


def _load_json(path):
    if not path:
        return None
    p = Path(path)
    if not p.is_file():
        return None
    try:
        return json.loads(p.read_text())
    except (OSError, json.JSONDecodeError):
        return None


def _fmt_val(val, unit, decimals=0):
    if val is None:
        return "—"
    if isinstance(val, str):
        return val
    if decimals == 0:
        num = f"{int(round(val)):,}"
    else:
        num = f"{float(val):,.{decimals}f}"
    return f"{num} {unit}" if unit else num


def _fmt_ratio(sexos, linux, higher_is_better=False):
    if not _is_num(sexos) or not _is_num(linux) or linux <= 0 or sexos <= 0:
        return "—"
    ratio = float(sexos) / float(linux)
    if higher_is_better:
        # >1.00x means SexOS is faster (higher throughput).
        return f"{ratio:.2f}x"
    # <1.00x means SexOS is faster (fewer cycles / ms / wakeups).
    return f"{ratio:.2f}x"


def _pick_sexos_1c(m):
    return m.get("1core-pku") or m.get("1core-nopku") or {}


def _pick_sexos_4c(m):
    return m.get("4core-nopku") or m.get("4core-pku") or {}


def build_scoreboard_rows(
    m,
    *,
    boot_times=None,
    start_times=None,
    ipc2_1core=None,
    ipc2_4core=None,
):
    """Builds structured scoreboard rows for all 7 required metric families."""
    s1 = _pick_sexos_1c(m)
    s1_nopku = m.get("1core-nopku") or {}
    s4 = _pick_sexos_4c(m)
    l1 = m.get("linux-1core") or {}
    l4 = m.get("linux-4core") or {}

    rows = []

    def add_row(metric, cores, sexos_val, linux_val, unit, *, decimals=0, higher_is_better=False, notes=""):
        rows.append(
            {
                "metric": metric,
                "cores": cores,
                "sexos_raw": sexos_val,
                "linux_raw": linux_val,
                "sexos": _fmt_val(sexos_val, unit, decimals),
                "linux": _fmt_val(linux_val, unit, decimals),
                "ratio": _fmt_ratio(sexos_val, linux_val, higher_is_better=higher_is_better),
                "direction": "↑ higher" if higher_is_better else "↓ lower",
                "notes": notes,
            }
        )

    # 1. Syscall
    add_row(
        "Syscall (`null_syscall`)",
        "1 (PKU)",
        s1.get("null_syscall"),
        l1.get("null_syscall"),
        "cycles/call",
        notes="SexOS syscall 40 vs Linux `getppid`",
    )
    if "null_syscall" in s1_nopku:
        add_row(
            "Syscall (`null_syscall`, no-PKU)",
            "1 (no-PKU)",
            s1_nopku.get("null_syscall"),
            l1.get("null_syscall"),
            "cycles/call",
            notes="KVM `-cpu host,-pku` (no WRPKRU)",
        )

    # 2. IPC round trip (1 and 4 cores)
    add_row(
        "IPC round trip (`ipc_roundtrip`)",
        "1",
        s1.get("ipc_roundtrip"),
        l1.get("ipc_roundtrip"),
        "cycles/trip",
        notes="SexOS PDX `files::ping` vs Linux pipe",
    )
    if ipc2_1core and _is_num(ipc2_1core.get("ipc2_roundtrip")):
        add_row(
            "IPC v2 round trip (`ipc2_roundtrip`)",
            "1",
            ipc2_1core.get("ipc2_roundtrip"),
            l1.get("ipc_roundtrip"),
            "cycles/trip",
            notes="SexOS endpoint syscall 105 vs Linux pipe",
        )
    add_row(
        "IPC round trip (`ipc_roundtrip`)",
        "4",
        s4.get("ipc_roundtrip"),
        l4.get("ipc_roundtrip"),
        "cycles/trip",
        notes="4-core KVM cross-core IPC vs Linux pipe",
    )
    if ipc2_4core and _is_num(ipc2_4core.get("ipc2_roundtrip")):
        add_row(
            "IPC v2 round trip (`ipc2_roundtrip`)",
            "4",
            ipc2_4core.get("ipc2_roundtrip"),
            l4.get("ipc_roundtrip"),
            "cycles/trip",
            notes="SexOS endpoint syscall 105 (4c) vs Linux pipe",
        )

    # 3. File create / stat / read 4K at 1 and 4 cores
    for key, label, unit in (
        ("file_create", "File create (`file_create`)", "cycles/call"),
        ("file_stat", "File stat (`file_stat`)", "cycles/call"),
        ("file_read_4k", "File read 4K (`file_read_4k`)", "cycles/read"),
    ):
        add_row(label, "1", s1.get(key), l1.get(key), unit, notes="SexOS Files vs Linux tmpfs/page cache")
        add_row(label, "4", s4.get(key), l4.get(key), unit, notes="4-core KVM")

    # 4. App launch to first frame
    sexos_launch_ms = None
    if start_times:
        jot = start_times.get("jot") or next(iter(start_times.values()), None)
        if isinstance(jot, dict) and jot.get("from_command_ms"):
            sexos_launch_ms = round(float(statistics.median(jot["from_command_ms"])), 1)
    linux_launch_ms = l1.get("app_launch_ms")
    add_row(
        "App launch to first frame",
        "1",
        sexos_launch_ms,
        linux_launch_ms,
        "ms",
        decimals=1,
        notes="SexOS `jot` `[spindle.enter]`→`[jot.ready]` vs Linux headless `fork+exec` static ELF",
    )

    # 5. Boot to desktop
    sexos_boot_ms = None
    if boot_times and isinstance(boot_times.get("median_ms"), dict):
        sexos_boot_ms = boot_times["median_ms"].get("desktop_ready")
    linux_boot_ms = l4.get("boot_to_init_ms") if l4.get("boot_to_init_ms") is not None else l1.get("boot_to_init_ms")
    add_row(
        "Boot to desktop",
        "4",
        sexos_boot_ms,
        linux_boot_ms,
        "ms",
        decimals=1,
        notes="SexOS cold boot→painted desktop (`remote_ready`) vs Linux cold boot→`/init` (no DM)",
    )

    # 6. Loopback TCP throughput
    sexos_tcp = s1.get("tcp_loopback_mib_s")
    linux_tcp = l1.get("tcp_loopback_mib_s")
    add_row(
        "Loopback TCP throughput",
        "1",
        sexos_tcp,
        linux_tcp,
        "MiB/s",
        decimals=2,
        higher_is_better=True,
        notes="`127.0.0.1` stream (SexOS 2 MiB vs Linux 16 MiB)",
    )

    # 7. Idle wakeups per second
    sexos_wakeups = s1.get("idle_wakeups_per_s")
    linux_wakeups = l1.get("idle_wakeups_per_s")
    if _is_num(sexos_wakeups):
        add_row(
            "Idle wakeups per second",
            "1",
            sexos_wakeups,
            linux_wakeups,
            "wakeups/s",
            decimals=2,
            notes="2 s idle window; Linux `/proc/stat` `intr/s`",
        )
    else:
        idle_pct = s1.get("idle_pct")
        pct_note = f" (ring-3 idle CPU: {idle_pct:.1f}%)" if _is_num(idle_pct) else ""
        add_row(
            "Idle wakeups per second",
            "1",
            "PENDING (kernel probe)",
            linux_wakeups,
            "wakeups/s",
            decimals=2,
            notes=f"Linux `/proc/stat` `intr/s` over 2 s; SexOS needs `OP_IDLE_WAKEUPS`{pct_note}",
        )

    return rows


def render_markdown_table(rows):
    lines = [
        "| Metric | Cores | SexOS (median of 3) | Linux Ubuntu (median of 3) | SexOS / Linux | Better | Notes |",
        "|--------|-------|--------------------:|---------------------------:|--------------:|--------|-------|",
    ]
    for r in rows:
        lines.append(
            f"| {r['metric']} | {r['cores']} | {r['sexos']} | {r['linux']} | {r['ratio']} | {r['direction']} | {r['notes']} |"
        )
    return "\n".join(lines)


def render_scoreboard_document(
    rows,
    *,
    host_cpu="unknown",
    linux_kernel="Ubuntu runner kernel",
    accel="kvm (-cpu host)",
    runs=3,
):
    table = render_markdown_table(rows)
    return "\n".join(
        [
            "# SexOS vs Linux Scoreboard",
            "",
            "Automated head-to-head benchmark scoreboard from the GitHub Actions KVM CI lane (`-accel kvm -cpu host`, median of 3 runs).",
            "",
            f"- **Host CPU:** `{host_cpu}`",
            f"- **Acceleration:** `{accel}`",
            f"- **Linux baseline:** `{linux_kernel}` (`tools/bench/linux/bench.c`, static `/init` in initramfs)",
            f"- **Aggregation:** Median of {runs} independent runs (`scripts/bench_median.py`)",
            "",
            table,
            "",
            "## Methodology & Footnotes",
            "",
            "1. **Syscall, IPC, File create/stat/read 4K:** Measured in TSC cycles per operation via `apps/bench` (`run bench`) on SexOS and `tools/bench/linux/bench.c` on Linux under identical QEMU `q35`, `-accel kvm -cpu host`, `512M` RAM, NVMe machine configs.",
            "2. **App launch to first frame:** SexOS measures `jot` from `[spindle.enter]` to `[jot.ready]` (`scripts/program_start_gate.py`, 3 runs). The minimal Linux initramfs has no display server, so its baseline is headless `fork + execve(\"/init\", [\"--noop\"]) + waitpid` (32 iterations per boot).",
            "3. **Boot to desktop:** SexOS measures wall-clock ms from QEMU start to painted desktop (`[spindle.ready]`, the console takes keys; 4-core KVM, 3 cold boots via `scripts/boot_time_gate.py`). Linux measures wall-clock ms from QEMU start to `/init` first instruction (`boot_to_init`, 4-core KVM, 3 cold boots, no systemd/display manager).",
            "4. **Loopback TCP throughput:** `127.0.0.1` TCP stream (SexOS `run +net bench tcp` 2 MiB via `sex_app::net`; Linux `bench.c` 16 MiB over `lo`).",
            "5. **Idle wakeups per second:** Linux measures `/proc/stat` `intr` delta over a 2-second idle `nanosleep`. SexOS does not yet expose kernel `IDLE_USAGE` (HLT/MWAIT wakeup count) to ring-3; `run bench idle` reports ring-3 idle CPU % via `SYS_STATS OP_OVERVIEW`, and the required ~15-line kernel probe is specified in [`docs/handoff/2026-11-30-scoreboard-kernel-probes.md`](../handoff/2026-11-30-scoreboard-kernel-probes.md).",
            "",
        ]
    )


def main(argv=None):
    p = argparse.ArgumentParser(description="Compute median of bench runs and render the SexOS vs Linux scoreboard.")
    p.add_argument("root", type=Path, help="Directory containing <config>-<n>/bench.json runs")
    p.add_argument("--boot-times", type=Path, default=None, help="Path to SexOS boot-times.json")
    p.add_argument("--start-times", type=Path, default=None, help="Path to SexOS start-times.json")
    p.add_argument("--ipc2-1core", type=Path, default=None, help="Path to SexOS 1-core ipc2.json")
    p.add_argument("--ipc2-4core", type=Path, default=None, help="Path to SexOS 4-core ipc2.json")
    p.add_argument("--host-cpu", default=None, help="Host CPU model string")
    p.add_argument("--linux-kernel", default=None, help="Linux kernel version string")
    p.add_argument("--scoreboard-md", type=Path, action="append", default=[], help="Write full SCOREBOARD.md to this path (repeatable)")
    p.add_argument("--summary", action="store_true", help="Print Markdown table to stdout and append to $GITHUB_STEP_SUMMARY if set")
    a = p.parse_args(argv)

    m = medians(a.root)
    for name, row in m.items():
        print(f"[bench.kvm.median] {name} " + json.dumps(row))
    (a.root / "medians.json").write_text(json.dumps(m, indent=1))

    boot_times = _load_json(a.boot_times)
    start_times = _load_json(a.start_times)
    ipc2_1core = _load_json(a.ipc2_1core)
    ipc2_4core = _load_json(a.ipc2_4core)

    rows = build_scoreboard_rows(
        m,
        boot_times=boot_times,
        start_times=start_times,
        ipc2_1core=ipc2_1core,
        ipc2_4core=ipc2_4core,
    )

    host_cpu = a.host_cpu or _detect_host_cpu()
    linux_kernel = (
        a.linux_kernel
        or (m.get("linux-1core") or {}).get("kernel")
        or (m.get("linux-4core") or {}).get("kernel")
        or "Ubuntu runner kernel"
    )
    doc = render_scoreboard_document(rows, host_cpu=host_cpu, linux_kernel=linux_kernel)

    for md_path in a.scoreboard_md:
        md_path.parent.mkdir(parents=True, exist_ok=True)
        md_path.write_text(doc)

    if a.summary or a.scoreboard_md:
        print("\n" + doc, flush=True)

    if a.summary:
        summary_file = os.environ.get("GITHUB_STEP_SUMMARY")
        if summary_file:
            with open(summary_file, "a", encoding="utf-8") as f:
                f.write("\n" + doc + "\n")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
