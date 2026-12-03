#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Standing SexOS-vs-Linux KVM Scoreboard harness and report generator.

Measures, aggregates (median-of-3), compares, checks for regressions, and renders
`docs/perf/SCOREBOARD.md` plus structured JSON across all 8 headline metrics:
  1. Null syscall latency (1 core)
  2. IPC round-trip (1 core and 4 cores)
  3. File create / stat / 4K read (1 core and 4 cores)
  4. App launch to first frame
  5. Boot to desktop
  6. Loopback TCP throughput
  7. Idle wakeups per second
  8. Climax compute/cache ratio
"""
from __future__ import annotations

import argparse
import json
import math
import os
import re
import subprocess
import sys
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Mapping, Optional, Sequence, Tuple

SCRIPT_DIR = Path(__file__).resolve().parent
ROOT = SCRIPT_DIR.parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from bench_median import aggregate_samples, medians as collect_dir_medians

BENCH_LINE_RE = re.compile(
    r"\[bench\]\s+name=(?P<name>[A-Za-z0-9_.-]+)\s+ops=(?P<ops>\d+)\s+cycles=(?P<cycles>\d+)(?:\s+per=(?P<per>[A-Za-z0-9_./-]+))?"
)
BENCH_METRIC_RE = re.compile(
    r"\[bench\.metric\]\s+name=(?P<name>[A-Za-z0-9_.-]+)\s+value=(?P<value>[0-9]+(?:\.[0-9]+)?)(?:\s+unit=(?P<unit>[A-Za-z0-9_./%-]+))?"
)
SCHED_ACTIVE_RE = re.compile(
    r"\[sched\.active\]\s+tick=\d+\s+second_distinct=\d+\s+window_peak=\d+\s+switches=(?P<switches>\d+)\s+domains=0x[0-9a-fA-F]+"
)

PENDING_MARKER = "pending KVM run"


@dataclass(frozen=True)
class MetricSpec:
    id: str
    group: int
    group_name: str
    label: str
    unit: str
    direction: str  # "lower" or "higher"
    is_ratio_only: bool = False
    regression_threshold_pct: float = 10.0


HEADLINE_METRICS: Tuple[MetricSpec, ...] = (
    MetricSpec("null_syscall_1c", 1, "Null syscall latency", "Null syscall (1 core)", "cycles/call", "lower"),
    MetricSpec("ipc_roundtrip_1c", 2, "IPC round-trip", "IPC round-trip (1 core)", "cycles/trip", "lower"),
    MetricSpec("ipc_roundtrip_4c", 2, "IPC round-trip", "IPC round-trip (4 cores)", "cycles/trip", "lower"),
    MetricSpec("file_create_1c", 3, "File create / stat / 4K read", "File create (1 core)", "cycles/op", "lower"),
    MetricSpec("file_stat_1c", 3, "File create / stat / 4K read", "File stat (1 core)", "cycles/call", "lower"),
    MetricSpec("file_read_4k_1c", 3, "File create / stat / 4K read", "File 4K read (1 core)", "cycles/read", "lower"),
    MetricSpec("file_create_4c", 3, "File create / stat / 4K read", "File create (4 cores)", "cycles/op", "lower"),
    MetricSpec("file_stat_4c", 3, "File create / stat / 4K read", "File stat (4 cores)", "cycles/call", "lower"),
    MetricSpec("file_read_4k_4c", 3, "File create / stat / 4K read", "File 4K read (4 cores)", "cycles/read", "lower"),
    MetricSpec("app_launch_first_frame", 4, "App launch to first frame", "App launch to first frame", "ms", "lower"),
    MetricSpec("boot_to_desktop", 5, "Boot to desktop", "Boot to desktop", "ms", "lower"),
    MetricSpec("loopback_tcp_throughput", 6, "Loopback TCP throughput", "Loopback TCP throughput", "MiB/s", "higher"),
    MetricSpec("idle_wakeups_per_s", 7, "Idle wakeups per second", "Idle wakeups per second", "wakeups/s", "lower"),
    MetricSpec("climax_compute_ratio", 8, "Climax compute/cache ratio", "Climax compute ratio (SexOS / Linux)", "%", "higher", is_ratio_only=True),
    MetricSpec("climax_cache_ratio", 8, "Climax compute/cache ratio", "Climax cache/memory ratio (SexOS / Linux)", "%", "higher", is_ratio_only=True),
)

METRIC_BY_ID: Dict[str, MetricSpec] = {m.id: m for m in HEADLINE_METRICS}

# Verified baseline numbers from docs/PERFORMANCE_REPORT_2026_11_14.md (TCG, Apple Silicon M5)
# and docs/CLIMAX_VS_LINUX_2026_11_14.md (TCG, 2 cores, 1 GiB RAM, 3 passes).
VERIFIED_TCG_BASELINE: Dict[str, Dict[str, Any]] = {
    "null_syscall_1c": {"sexos": 2, "linux": None, "note": "TCG 1c (0.26 us @ 0.006 GHz guest TSC)"},
    "ipc_roundtrip_1c": {"sexos": 55, "linux": None, "note": "TCG 1c (8.64 us PDX ping to sexfiles)"},
    "ipc_roundtrip_4c": {"sexos": None, "linux": None, "note": "No 4-core TCG baseline recorded"},
    "file_create_1c": {"sexos": None, "linux": None, "note": "Added in L9 scoreboard harness"},
    "file_stat_1c": {"sexos": 2, "linux": None, "note": "TCG 1c (0.27 us cached size query)"},
    "file_read_4k_1c": {"sexos": 1292, "linux": None, "note": "TCG 1c (201.41 us scattered 4 KiB read)"},
    "file_create_4c": {"sexos": None, "linux": None, "note": "Added in L9 scoreboard harness"},
    "file_stat_4c": {"sexos": None, "linux": None, "note": "No 4-core TCG baseline recorded"},
    "file_read_4k_4c": {"sexos": None, "linux": None, "note": "No 4-core TCG baseline recorded"},
    "app_launch_first_frame": {"sexos": 1368.4, "linux": None, "note": "TCG 1c (`jot` cold launch; range 1279.0-4664.6 ms)"},
    "boot_to_desktop": {"sexos": 6244.9, "linux": None, "note": "TCG 1c (cold boot to linen remote_ready)"},
    "loopback_tcp_throughput": {"sexos": None, "linux": None, "note": "Added in L9 scoreboard harness"},
    "idle_wakeups_per_s": {"sexos": None, "linux": None, "note": "Added in L9 scoreboard harness"},
    "climax_compute_ratio": {"sexos": 113.0, "linux": 100.0, "note": "TCG 2c geomean (ARX 107.2%, SHA-256 120.4%, GEMM 110.8%, DSP 114.0%)"},
    "climax_cache_ratio": {"sexos": 155.2, "linux": 100.0, "note": "TCG 2c geomean (STREAM 108.0%, L1 118.2%, L2 106.3%, L3 365.8%, DRAM 181.2%)"},
}

CLIMAX_SUBSYSTEMS_BASELINE: List[Dict[str, Any]] = [
    {"subsystem": "Integer ARX Throughput", "category": "compute", "unit": "Mops/s", "sexos_tcg": 4106.47, "linux_tcg": 3832.34, "ratio_pct": 107.2},
    {"subsystem": "SHA-256 Digest Compression", "category": "compute", "unit": "Kops/s", "sexos_tcg": 611429.00, "linux_tcg": 507896.20, "ratio_pct": 120.4},
    {"subsystem": "GEMM 64x64 Matrix Multiply", "category": "compute", "unit": "MFLOP/s", "sexos_tcg": 119.09, "linux_tcg": 107.52, "ratio_pct": 110.8},
    {"subsystem": "Biquad DSP Audio Filter", "category": "compute", "unit": "Mops/s", "sexos_tcg": 207.45, "linux_tcg": 181.97, "ratio_pct": 114.0},
    {"subsystem": "STREAM Triad Bandwidth", "category": "cache", "unit": "MB/s", "sexos_tcg": 1299.56, "linux_tcg": 1203.27, "ratio_pct": 108.0},
    {"subsystem": "Sattolo L1 Cache (4 KiB)", "category": "cache", "unit": "Mhops/s", "sexos_tcg": 219.67, "linux_tcg": 185.87, "ratio_pct": 118.2},
    {"subsystem": "Sattolo L2 Cache (256 KiB)", "category": "cache", "unit": "Mhops/s", "sexos_tcg": 193.31, "linux_tcg": 181.82, "ratio_pct": 106.3},
    {"subsystem": "Sattolo L3 Cache (4 MiB)", "category": "cache", "unit": "Mhops/s", "sexos_tcg": 46.65, "linux_tcg": 12.75, "ratio_pct": 365.8},
    {"subsystem": "Sattolo DRAM (16 MiB)", "category": "cache", "unit": "Mhops/s", "sexos_tcg": 14.17, "linux_tcg": 7.82, "ratio_pct": 181.2},
]


@dataclass(frozen=True)
class DesktopMetricSpec:
    id: str
    component: str
    label: str
    unit: str
    direction: str  # "lower" or "higher"
    budget: float
    regression_threshold_pct: float = 10.0


DESKTOP_METRICS: Tuple[DesktopMetricSpec, ...] = (
    DesktopMetricSpec(
        "sexdisplay_alpha_over_1080p_ms",
        "sexdisplay",
        "1080p SIMD alpha-over frame time",
        "ms",
        "lower",
        budget=4.0,
    ),
    DesktopMetricSpec(
        "sexdisplay_glass_blur_1080p_ms",
        "sexdisplay",
        "1080p SIMD glass-blur frame time",
        "ms",
        "lower",
        budget=8.0,
    ),
    DesktopMetricSpec(
        "sex_vt_full_frame_160x48_ms",
        "sex-vt",
        "sex-vt 160x48 full-frame render",
        "ms",
        "lower",
        budget=8.0,
    ),
    DesktopMetricSpec(
        "vellum_pdf_1080p_render_ms",
        "vellum (apps/pdf)",
        "Vellum 1080p PDF page render",
        "ms",
        "lower",
        budget=50.0,
    ),
    DesktopMetricSpec(
        "swar_elf_scan_mb_s",
        "sex-pdx",
        "SWAR ELF opcode scan throughput",
        "MB/s",
        "higher",
        budget=2000.0,
    ),
)

DESKTOP_METRIC_BY_ID: Dict[str, DesktopMetricSpec] = {m.id: m for m in DESKTOP_METRICS}

# Verified Wave 1 host release microbenchmark measurements (Apple Silicon M5, rustc -O).
VERIFIED_WAVE1_DESKTOP_METRICS: Dict[str, Dict[str, Any]] = {
    "sexdisplay_alpha_over_1080p_ms": {
        "value": 0.51,
        "baseline_scalar": 1.32,
        "speedup": "2.56x vs scalar",
        "source": "docs/handoff/ledger/2026-12-02-l3-sexdisplay-simd.md",
        "note": "1920x1080 src_over_premul (10.28 ms / 20 frames; scalar 26.34 ms)",
    },
    "sexdisplay_glass_blur_1080p_ms": {
        "value": 4.29,
        "baseline_scalar": 8.02,
        "speedup": "1.87x vs scalar",
        "source": "docs/handoff/ledger/2026-12-02-l3-sexdisplay-simd.md",
        "note": "2-pass 1080p H+V box_line r=12 (9.92 ms / 5,000 x 1920px lines; scalar 18.56 ms)",
    },
    "sex_vt_full_frame_160x48_ms": {
        "value": 1.52,
        "baseline_scalar": None,
        "speedup": "1.70 ms w/ ligatures",
        "source": "docs/handoff/ledger/2026-12-02-l6-toolkit-spindle.md",
        "note": "160x48 zero-alloc Painter::draw release bench (gate < 8 ms)",
    },
    "vellum_pdf_1080p_render_ms": {
        "value": 20.0,
        "baseline_scalar": None,
        "speedup": "< 50 ms budget",
        "source": "docs/handoff/ledger/2026-12-02-l8-office-ai-suite.md",
        "note": "1920x2484 warm-cache render; full 24-test release suite completes in ~20 ms",
    },
    "swar_elf_scan_mb_s": {
        "value": 6253.2,
        "baseline_scalar": 982.3,
        "speedup": "6.37x vs byte scan",
        "source": "docs/handoff/ledger/2026-12-02-l1-kernel-pass2.md",
        "note": "16 MiB executable image in 2,683 us (byte-by-byte 17,080 us)",
    },
}


def parse_bench_serial(text: str) -> Dict[str, Any]:
    """Parse `[bench]` and `[bench.metric]` lines from SexOS or Linux serial logs."""
    out: Dict[str, Any] = {}
    for line in text.splitlines():
        m = BENCH_LINE_RE.search(line)
        if m:
            out[m.group("name")] = int(m.group("cycles"))
            continue
        mm = BENCH_METRIC_RE.search(line)
        if mm:
            out[mm.group("name")] = float(mm.group("value"))
    return out


def parse_idle_wakeups_serial(text: str) -> Optional[float]:
    """Extract idle wakeups/s from `[bench.metric]` or SexOS `[sched.active]` lines."""
    parsed = parse_bench_serial(text)
    if "idle_wakeups_per_s" in parsed:
        return round(float(parsed["idle_wakeups_per_s"]), 3)
    switches = [int(m.group("switches")) for m in SCHED_ACTIVE_RE.finditer(text)]
    if not switches:
        return None
    # Skip the first window which may include boot/transition activity when >=2 samples exist.
    steady = switches[1:] if len(switches) > 1 else switches
    return round(float(sum(steady)) / len(steady), 3)


def parse_boot_times_json(data: Mapping[str, Any]) -> Optional[float]:
    """Extract desktop_ready median ms from `boot_time_gate.py`'s boot-times.json."""
    med = data.get("median_ms")
    if isinstance(med, Mapping) and isinstance(med.get("desktop_ready"), (int, float)):
        return round(float(med["desktop_ready"]), 3)
    return None


def parse_virtio_net_json(data: Mapping[str, Any]) -> Optional[float]:
    """Extract TCP throughput (MiB/s) from `virtio_net_bench_gate.py`'s result.json."""
    for key in ("throughput_mib_s", "mib_per_s"):
        val = data.get(key)
        if isinstance(val, (int, float)):
            return round(float(val), 3)
    tp = data.get("throughput")
    if isinstance(tp, Mapping):
        for key in ("mib_per_s", "throughput_mib_s", "mib_s"):
            val = tp.get(key)
            if isinstance(val, (int, float)):
                return round(float(val), 3)
        kib = tp.get("kib_per_s")
        if isinstance(kib, (int, float)):
            return round(float(kib) / 1024.0, 3)
    return None


def geometric_mean(values: Sequence[float]) -> float:
    """Compute geometric mean of positive floats."""
    pos = [v for v in values if v > 0.0]
    if not pos:
        raise ValueError("geometric_mean requires at least one positive value")
    return math.exp(sum(math.log(v) for v in pos) / len(pos))


def parse_climax_summary(subsystems: Sequence[Mapping[str, Any]]) -> Dict[str, float]:
    """Compute Climax compute and cache/memory SexOS/Linux ratios (%) via geometric mean."""
    compute_ratios: List[float] = []
    cache_ratios: List[float] = []
    for row in subsystems:
        cat = str(row.get("category", "")).lower()
        sexos_v = row.get("sexos") if "sexos" in row else row.get("sexos_tcg")
        linux_v = row.get("linux") if "linux" in row else row.get("linux_tcg")
        if isinstance(sexos_v, (int, float)) and isinstance(linux_v, (int, float)) and linux_v > 0:
            ratio = float(sexos_v) / float(linux_v)
            if cat == "compute":
                compute_ratios.append(ratio)
            elif cat in ("cache", "memory"):
                cache_ratios.append(ratio)
    out: Dict[str, float] = {}
    if compute_ratios:
        out["climax_compute_ratio"] = round(geometric_mean(compute_ratios) * 100.0, 1)
    if cache_ratios:
        out["climax_cache_ratio"] = round(geometric_mean(cache_ratios) * 100.0, 1)
    return out


def _ingest_os_dir(root: Path, os_name: str) -> Dict[str, Dict[str, Any]]:
    """Aggregate median-of-N metrics from a directory of benchmark run folders."""
    out: Dict[str, Dict[str, Any]] = {}
    if not root.exists():
        return out

    grouped = collect_dir_medians(root)

    def _put_from_group(group_keys: Sequence[str], src_key: str, dst_metric: str) -> None:
        for gk in group_keys:
            row = grouped.get(gk)
            if row and src_key in row:
                spread = row.get("spread", {}).get(src_key, [row[src_key], row[src_key]])
                out[dst_metric] = {
                    "runs": row["runs"],
                    "median": row[src_key],
                    "min": spread[0],
                    "max": spread[1],
                }
                return

    one_core_groups = ("1core-pku", "1core-nopku", "1core", f"{os_name}-1core", "linux-1core")
    four_core_groups = ("4core-pku", "4core-nopku", "4core", f"{os_name}-4core", "linux-4core")

    _put_from_group(one_core_groups, "null_syscall", "null_syscall_1c")
    _put_from_group(one_core_groups, "ipc_roundtrip", "ipc_roundtrip_1c")
    _put_from_group(four_core_groups, "ipc_roundtrip", "ipc_roundtrip_4c")
    _put_from_group(one_core_groups, "file_create", "file_create_1c")
    _put_from_group(one_core_groups, "file_stat", "file_stat_1c")
    _put_from_group(one_core_groups, "file_read_4k", "file_read_4k_1c")
    _put_from_group(four_core_groups, "file_create", "file_create_4c")
    _put_from_group(four_core_groups, "file_stat", "file_stat_4c")
    _put_from_group(four_core_groups, "file_read_4k", "file_read_4k_4c")
    _put_from_group(one_core_groups, "loopback_tcp_mib_s", "loopback_tcp_throughput")
    _put_from_group(one_core_groups, "idle_wakeups_per_s", "idle_wakeups_per_s")
    _put_from_group(one_core_groups, "boot_to_init_ms", "boot_to_desktop")
    _put_from_group(one_core_groups, "proc_spawn_ms", "app_launch_first_frame")

    # Optional dedicated JSON files (boot-times.json, net-result.json, app-launch.json)
    boot_file = root / "boot-times.json"
    if boot_file.exists():
        val = parse_boot_times_json(json.loads(boot_file.read_text()))
        if val is not None:
            out["boot_to_desktop"] = {"runs": 3, "median": val, "min": val, "max": val}

    net_file = root / "result.json"
    if net_file.exists():
        val = parse_virtio_net_json(json.loads(net_file.read_text()))
        if val is not None:
            out["loopback_tcp_throughput"] = {"runs": 1, "median": val, "min": val, "max": val}

    return out


def compute_ratio_text(spec: MetricSpec, sexos_val: Optional[float], linux_val: Optional[float]) -> str:
    """Format an unambiguous SexOS vs Linux comparison string."""
    if spec.is_ratio_only:
        if sexos_val is None:
            return PENDING_MARKER
        return f"{sexos_val:.1f}%"
    if sexos_val is None or linux_val is None or sexos_val <= 0 or linux_val <= 0:
        return PENDING_MARKER
    if spec.direction == "lower":
        factor = linux_val / sexos_val
        if factor >= 1.0:
            return f"{factor:.2f}x faster"
        return f"{(1.0 / factor):.2f}x slower"
    factor = sexos_val / linux_val
    if factor >= 1.0:
        return f"{factor:.2f}x higher"
    return f"{(1.0 / factor):.2f}x lower"


def detect_regressions(
    current_metrics: Mapping[str, Mapping[str, Any]],
    baseline_metrics: Mapping[str, Mapping[str, Any]],
    threshold_pct: float = 10.0,
    target_os: str = "sexos",
) -> Tuple[bool, List[Dict[str, Any]]]:
    """Compare current medians against a reference baseline and flag regressions.

    Returns `(all_passed, findings)`.
    """
    passed = True
    findings: List[Dict[str, Any]] = []
    for spec in HEADLINE_METRICS:
        cur_entry = current_metrics.get(spec.id, {})
        base_entry = baseline_metrics.get(spec.id, {})
        cur_os = cur_entry.get(target_os)
        base_os = base_entry.get(target_os)
        cur_val = cur_os.get("median") if isinstance(cur_os, Mapping) else cur_os
        base_val = base_os.get("median") if isinstance(base_os, Mapping) else base_os

        if cur_val is None or base_val is None or base_val == 0:
            findings.append({
                "metric": spec.id,
                "label": spec.label,
                "baseline": base_val,
                "current": cur_val,
                "delta_pct": None,
                "direction": spec.direction,
                "status": "PENDING",
            })
            continue

        cur_f = float(cur_val)
        base_f = float(base_val)
        # Positive `degradation_pct` means worse than baseline.
        if spec.direction == "lower":
            degradation_pct = ((cur_f - base_f) / base_f) * 100.0
        else:
            degradation_pct = ((base_f - cur_f) / base_f) * 100.0

        limit = threshold_pct if threshold_pct is not None else spec.regression_threshold_pct
        if degradation_pct > limit:
            status = "REGRESSION"
            passed = False
        elif degradation_pct < -limit:
            status = "IMPROVED"
        else:
            status = "OK"

        findings.append({
            "metric": spec.id,
            "label": spec.label,
            "baseline": base_val,
            "current": cur_val,
            "delta_pct": round(degradation_pct, 2),
            "direction": spec.direction,
            "status": status,
        })
    return passed, findings


def evaluate_desktop_budget(spec: DesktopMetricSpec, value: Optional[float]) -> str:
    """Evaluate a desktop UI / responsiveness metric against its target budget."""
    if value is None:
        return "PENDING"
    if spec.direction == "lower":
        return "PASS" if float(value) <= spec.budget else "OVER_BUDGET"
    return "PASS" if float(value) >= spec.budget else "OVER_BUDGET"


def detect_desktop_regressions(
    current_desktop: Mapping[str, Mapping[str, Any]],
    baseline_desktop: Mapping[str, Mapping[str, Any]],
    threshold_pct: float = 10.0,
) -> Tuple[bool, List[Dict[str, Any]]]:
    """Compare current desktop UI metrics against a baseline and flag regressions."""
    passed = True
    findings: List[Dict[str, Any]] = []
    for spec in DESKTOP_METRICS:
        cur_entry = current_desktop.get(spec.id, {})
        base_entry = baseline_desktop.get(spec.id, {})
        cur_val = cur_entry.get("value") if isinstance(cur_entry, Mapping) else cur_entry
        base_val = base_entry.get("value") if isinstance(base_entry, Mapping) else base_entry

        if cur_val is None or base_val is None or base_val == 0:
            findings.append({
                "metric": spec.id,
                "label": spec.label,
                "baseline": base_val,
                "current": cur_val,
                "delta_pct": None,
                "direction": spec.direction,
                "status": "PENDING",
            })
            continue

        cur_f = float(cur_val)
        base_f = float(base_val)
        if spec.direction == "lower":
            degradation_pct = ((cur_f - base_f) / base_f) * 100.0
        else:
            degradation_pct = ((base_f - cur_f) / base_f) * 100.0

        limit = threshold_pct if threshold_pct is not None else spec.regression_threshold_pct
        if degradation_pct > limit:
            status = "REGRESSION"
            passed = False
        elif degradation_pct < -limit:
            status = "IMPROVED"
        else:
            status = "OK"

        findings.append({
            "metric": spec.id,
            "label": spec.label,
            "baseline": base_val,
            "current": cur_val,
            "delta_pct": round(degradation_pct, 2),
            "direction": spec.direction,
            "status": status,
        })
    return passed, findings


def build_scoreboard(
    sexos_kvm: Optional[Mapping[str, Mapping[str, Any]]] = None,
    linux_kvm: Optional[Mapping[str, Mapping[str, Any]]] = None,
    climax_kvm: Optional[Mapping[str, float]] = None,
    metadata: Optional[Mapping[str, Any]] = None,
    desktop_overrides: Optional[Mapping[str, Any]] = None,
) -> Dict[str, Any]:
    """Assemble the canonical structured JSON scoreboard (v2)."""
    sexos_kvm = sexos_kvm or {}
    linux_kvm = linux_kvm or {}
    climax_kvm = climax_kvm or {}
    desktop_overrides = desktop_overrides or {}

    meta = {
        "schema_version": 2,
        "generated_at_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "kvm_cpu": "host",
        "aggregation": "median-of-3",
        "baseline_sources": [
            "docs/PERFORMANCE_REPORT_2026_11_14.md",
            "docs/CLIMAX_VS_LINUX_2026_11_14.md",
            "docs/handoff/ledger/2026-12-02-l1-kernel-pass2.md",
            "docs/handoff/ledger/2026-12-02-l3-sexdisplay-simd.md",
            "docs/handoff/ledger/2026-12-02-l6-toolkit-spindle.md",
            "docs/handoff/ledger/2026-12-02-l8-office-ai-suite.md",
        ],
    }
    if metadata:
        meta.update(metadata)

    metrics_out: Dict[str, Dict[str, Any]] = {}
    for spec in HEADLINE_METRICS:
        s_entry = sexos_kvm.get(spec.id)
        l_entry = linux_kvm.get(spec.id)
        if spec.id in climax_kvm:
            s_entry = {"runs": 3, "median": climax_kvm[spec.id], "min": climax_kvm[spec.id], "max": climax_kvm[spec.id]}
            l_entry = {"runs": 3, "median": 100.0, "min": 100.0, "max": 100.0}

        s_med = s_entry["median"] if isinstance(s_entry, Mapping) else None
        l_med = l_entry["median"] if isinstance(l_entry, Mapping) else None
        base = VERIFIED_TCG_BASELINE.get(spec.id, {})
        kvm_complete = (s_med is not None) if spec.is_ratio_only else (s_med is not None and l_med is not None)

        metrics_out[spec.id] = {
            "group": spec.group,
            "group_name": spec.group_name,
            "label": spec.label,
            "unit": spec.unit,
            "direction": spec.direction,
            "sexos": s_entry,
            "linux": l_entry,
            "kvm_ratio": compute_ratio_text(spec, s_med, l_med),
            "kvm_status": "measured" if kvm_complete else PENDING_MARKER,
            "tcg_baseline": {
                "sexos": base.get("sexos"),
                "linux": base.get("linux"),
                "note": base.get("note", ""),
            },
        }

    desktop_out: Dict[str, Dict[str, Any]] = {}
    for dspec in DESKTOP_METRICS:
        seed = VERIFIED_WAVE1_DESKTOP_METRICS.get(dspec.id, {})
        override = desktop_overrides.get(dspec.id)
        if isinstance(override, Mapping):
            val = override.get("value", seed.get("value"))
            note = override.get("note", seed.get("note", ""))
            speedup = override.get("speedup", seed.get("speedup", "—"))
            source = override.get("source", seed.get("source", ""))
        elif isinstance(override, (int, float)):
            val = float(override)
            note = seed.get("note", "")
            speedup = seed.get("speedup", "—")
            source = seed.get("source", "")
        else:
            val = seed.get("value")
            note = seed.get("note", "")
            speedup = seed.get("speedup", "—")
            source = seed.get("source", "")

        desktop_out[dspec.id] = {
            "component": dspec.component,
            "label": dspec.label,
            "unit": dspec.unit,
            "direction": dspec.direction,
            "value": val,
            "budget": dspec.budget,
            "budget_status": evaluate_desktop_budget(dspec, val),
            "speedup": speedup,
            "source": source,
            "note": note,
        }

    return {
        "metadata": meta,
        "metrics": metrics_out,
        "desktop_metrics": desktop_out,
        "climax_subsystems": CLIMAX_SUBSYSTEMS_BASELINE,
    }


def _fmt_val(entry: Optional[Mapping[str, Any]], unit: str, is_ratio_only: bool = False) -> str:
    if not isinstance(entry, Mapping) or entry.get("median") is None:
        return f"*{PENDING_MARKER}*"
    med = entry["median"]
    if isinstance(med, int):
        s = f"{med:,}"
    else:
        s = f"{med:.1f}" if is_ratio_only else f"{med:,.2f}"
    if is_ratio_only:
        return f"**{s}%**"
    lo, hi = entry.get("min"), entry.get("max")
    if lo is not None and hi is not None and lo != hi:
        lo_s = f"{lo:,}" if isinstance(lo, int) else f"{lo:,.1f}"
        hi_s = f"{hi:,}" if isinstance(hi, int) else f"{hi:,.1f}"
        return f"**{s}** {unit} ({lo_s}–{hi_s})"
    return f"**{s}** {unit}"


def _fmt_tcg_baseline(spec: MetricSpec, base: Mapping[str, Any]) -> str:
    s = base.get("sexos")
    if s is None:
        return "—"
    if spec.is_ratio_only:
        return f"{s:.1f}%"
    if isinstance(s, int):
        return f"{s:,} {spec.unit}"
    return f"{s:,.1f} {spec.unit}"


def _fmt_desktop_val(val: Optional[float], unit: str) -> str:
    if val is None:
        return "—"
    if unit == "MB/s":
        return f"**{val:,.1f}** {unit}"
    return f"**{val:,.2f}** {unit}"


def _fmt_desktop_budget(spec: DesktopMetricSpec) -> str:
    op = "<=" if spec.direction == "lower" else ">="
    if spec.unit == "MB/s":
        return f"{op} {spec.budget:,.0f} {spec.unit}"
    return f"{op} {spec.budget:.1f} {spec.unit}"


def render_markdown(scoreboard: Mapping[str, Any]) -> str:
    """Render the standing SexOS-vs-Linux KVM Scoreboard (v2) as GitHub-Flavored Markdown."""
    meta = scoreboard.get("metadata", {})
    metrics = scoreboard.get("metrics", {})
    desktop_metrics = scoreboard.get("desktop_metrics", {})
    climax_rows = scoreboard.get("climax_subsystems", CLIMAX_SUBSYSTEMS_BASELINE)

    measured_count = sum(1 for m in metrics.values() if m.get("kvm_status") == "measured")
    total_count = len(HEADLINE_METRICS)
    desktop_pass_count = sum(
        1 for d in desktop_metrics.values() if d.get("budget_status") == "PASS"
    )
    desktop_total = len(DESKTOP_METRICS)

    lines: List[str] = [
        "# SexOS vs Linux — Standing KVM Performance Scoreboard (v2)",
        "",
        "> **Machine-generated by [`scripts/sexos_vs_linux_scoreboard.py`](../../scripts/sexos_vs_linux_scoreboard.py).**",
        "> Aggregates **median-of-3** runs on identical QEMU KVM hardware (`-accel kvm -cpu host`, `q35`, NVMe) for both **SexOS** and **Ubuntu Linux**, plus Wave 1/2 Desktop UI & Interactive Responsiveness budgets.",
        "",
        "## Environment & Methodology",
        "",
        f"- **KVM CPU Model:** `-cpu {meta.get('kvm_cpu', 'host')}` (hardware-accelerated x86_64 KVM CI lane)",
        f"- **Aggregation:** `{meta.get('aggregation', 'median-of-3')}` (`scripts/bench_median.py`)",
        f"- **KVM Coverage:** `{measured_count}/{total_count}` headline rows measured on KVM (`{total_count - measured_count}` {PENDING_MARKER})",
        f"- **Desktop UI & Interactive Budgets:** `{desktop_pass_count}/{desktop_total}` within Wave 2 budget",
        "- **Binary Size Budgets:** Tracked via [`scripts/binary_size_budget.py`](../../scripts/binary_size_budget.py) against [`docs/perf/binary_budgets.json`](./binary_budgets.json)",
        "- **Verified TCG Baselines:** [`docs/PERFORMANCE_REPORT_2026_11_14.md`](../PERFORMANCE_REPORT_2026_11_14.md) and [`docs/CLIMAX_VS_LINUX_2026_11_14.md`](../CLIMAX_VS_LINUX_2026_11_14.md) (Apple Silicon TCG; kept in a separate column so TCG numbers are never mixed with KVM `-cpu host` cycles)",
        "",
        "---",
        "",
        "## Headline 8-Metric Scoreboard (SexOS vs Ubuntu Linux)",
        "",
        "| # | Metric | Unit | Better | SexOS (KVM Med-of-3) | Linux (KVM Med-of-3) | KVM Ratio | Verified TCG Baseline | Status |",
        "| :-: | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |",
    ]

    for spec in HEADLINE_METRICS:
        row = metrics.get(spec.id, {})
        better = "Lower" if spec.direction == "lower" else "Higher"
        s_str = _fmt_val(row.get("sexos"), spec.unit, spec.is_ratio_only)
        l_str = "100.0%" if (spec.is_ratio_only and row.get("kvm_status") == "measured") else (
            f"*{PENDING_MARKER}*" if spec.is_ratio_only else _fmt_val(row.get("linux"), spec.unit, False)
        )
        ratio_str = row.get("kvm_ratio", PENDING_MARKER)
        if ratio_str == PENDING_MARKER:
            ratio_str = f"*{PENDING_MARKER}*"
        tcg_str = _fmt_tcg_baseline(spec, row.get("tcg_baseline", {}))
        status_str = "Measured (KVM)" if row.get("kvm_status") == "measured" else f"*{PENDING_MARKER}*"
        lines.append(
            f"| {spec.group} | {spec.label} | `{spec.unit}` | {better} | {s_str} | {l_str} | {ratio_str} | {tcg_str} | {status_str} |"
        )

    lines.extend([
        "",
        "### Notes on Verified TCG Baselines",
        "- **Null syscall / IPC round-trip / File stat / File 4K read:** Measured via `apps/bench` (`run bench`) over 3 passes on Apple Silicon M5 TCG (`-smp 1`, calibrated guest TSC 0.006 GHz).",
        "- **App launch to first frame:** `jot` cold launch (`1,368.4 ms` total = `1,131.4 ms` ELF fetch/load + `237.0 ms` init-to-frame; range across 15 apps: `1,279.0 ms` `flash` to `4,664.6 ms` `assuit`).",
        "- **Boot to desktop:** Cold boot from QEMU start to `[linen.fast_paint] sid=200 ... reason=remote_ready` (`6,244.9 ms` median of 3).",
        "- **Climax compute/cache ratios:** Geometric mean across identical `#![no_std]` `climax-core` Rust kernels (`-C opt-level=3 -C codegen-units=1`, bit-exact checksums verified).",
        "",
        "---",
        "",
        "## Desktop UI & Interactive Responsiveness Metrics (Wave 1/2)",
        "",
        "| Component | Metric | Unit | Better | Measured (Wave 1/2) | Budget | Status | Speedup / Notes |",
        "| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :--- |",
    ])

    for dspec in DESKTOP_METRICS:
        drow = desktop_metrics.get(dspec.id, {})
        val = drow.get("value")
        better = "Lower" if dspec.direction == "lower" else "Higher"
        bstatus = drow.get("budget_status", evaluate_desktop_budget(dspec, val))
        bstatus_md = "**OVER BUDGET**" if bstatus == "OVER_BUDGET" else ("PASS" if bstatus == "PASS" else "*pending*")
        speedup = drow.get("speedup", "—")
        note = drow.get("note", "")
        note_col = f"{speedup} ({note})" if note else speedup
        lines.append(
            f"| `{dspec.component}` | {dspec.label} | `{dspec.unit}` | {better} | "
            f"{_fmt_desktop_val(val, dspec.unit)} | {_fmt_desktop_budget(dspec)} | {bstatus_md} | {note_col} |"
        )

    lines.extend([
        "",
        "---",
        "",
        "## Climax Compute & Cache Subsystem Breakdown (Metric #8)",
        "",
        "| Subsystem | Category | Unit | SexOS (TCG Med) | Linux (TCG Med) | TCG Ratio | KVM Ratio |",
        "| :--- | :---: | :---: | :---: | :---: | :---: | :---: |",
    ])

    for item in climax_rows:
        lines.append(
            f"| {item['subsystem']} | {item['category']} | `{item['unit']}` | "
            f"{item['sexos_tcg']:,.2f} | {item['linux_tcg']:,.2f} | **{item['ratio_pct']:.1f}%** | *{PENDING_MARKER}* |"
        )

    lines.extend([
        "",
        "---",
        "",
        "## Reproducing on a KVM Runner (`-cpu host`)",
        "",
        "```bash",
        "# 1. Run SexOS KVM benchmarks (median of 3, 1 core + 4 cores):",
        "for run in 1 2 3; do",
        "  python3 scripts/program_bench_gate.py --accel kvm --iso sexos-v1.0.0.iso --source-disk blank.img --out /tmp/kvm/sexos/1core-pku-$run",
        "  SEXOS_GATE_CORES=4 python3 scripts/program_bench_gate.py --accel kvm --iso sexos-v1.0.0.iso --source-disk blank.img --out /tmp/kvm/sexos/4core-pku-$run",
        "done",
        "",
        "# 2. Run Linux KVM benchmarks on the same machine (median of 3, 1 core + 4 cores):",
        "for run in 1 2 3; do",
        "  BENCH_ACCEL=kvm BENCH_OUT=/tmp/kvm/linux/1core-$run tools/bench/linux/run.sh /boot/vmlinuz 1",
        "  BENCH_ACCEL=kvm BENCH_OUT=/tmp/kvm/linux/4core-$run tools/bench/linux/run.sh /boot/vmlinuz 4",
        "done",
        "",
        "# 3. Aggregate median-of-3, emit JSON, and regenerate docs/perf/SCOREBOARD.md:",
        "python3 scripts/sexos_vs_linux_scoreboard.py \\",
        "  --sexos-dir /tmp/kvm/sexos \\",
        "  --linux-dir /tmp/kvm/linux \\",
        "  --json-out /tmp/kvm/scoreboard.json \\",
        "  --markdown-out docs/perf/SCOREBOARD.md",
        "```",
        "",
    ])
    return "\n".join(lines)


def build_kvm_command_plan(
    iso: Path,
    source_disk: Path,
    linux_kernel: Path,
    work_dir: Path,
    runs: int = 3,
    linux_mods: Optional[Path] = None,
) -> List[Dict[str, Any]]:
    """Build the ordered list of KVM commands for median-of-N SexOS + Linux benchmarking."""
    plan: List[Dict[str, Any]] = []
    for run in range(1, runs + 1):
        plan.append({
            "label": f"sexos-1core-pku-{run}",
            "cmd": [
                sys.executable, str(ROOT / "scripts/program_bench_gate.py"),
                "--accel", "kvm", "--iso", str(iso), "--source-disk", str(source_disk),
                "--out", str(work_dir / "sexos" / f"1core-pku-{run}"),
            ],
            "env": {"SEXOS_GATE_CORES": "1"},
        })
        plan.append({
            "label": f"sexos-4core-pku-{run}",
            "cmd": [
                sys.executable, str(ROOT / "scripts/program_bench_gate.py"),
                "--accel", "kvm", "--iso", str(iso), "--source-disk", str(source_disk),
                "--out", str(work_dir / "sexos" / f"4core-pku-{run}"),
            ],
            "env": {"SEXOS_GATE_CORES": "4"},
        })
        for cores in (1, 4):
            cmd = ["bash", str(ROOT / "tools/bench/linux/run.sh"), str(linux_kernel), str(cores)]
            if linux_mods is not None:
                cmd.append(str(linux_mods))
            plan.append({
                "label": f"linux-{cores}core-{run}",
                "cmd": cmd,
                "env": {
                    "BENCH_ACCEL": "kvm",
                    "BENCH_CPU": "host",
                    "BENCH_OUT": str(work_dir / "linux" / f"{cores}core-{run}"),
                },
            })
    return plan


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="SexOS vs Linux Standing KVM Scoreboard")
    parser.add_argument("--seed-baseline", action="store_true", help="Emit scoreboard seeded with verified TCG baselines and pending KVM markers")
    parser.add_argument("--sexos-dir", type=Path, help="Directory of SexOS KVM run outputs (<config>-<n>/bench.json)")
    parser.add_argument("--linux-dir", type=Path, help="Directory of Linux KVM run outputs (<config>-<n>/bench.json)")
    parser.add_argument("--desktop-json", type=Path, help="Optional JSON overriding desktop UI & interactive responsiveness metrics")
    parser.add_argument("--input-json", type=Path, help="Load an existing scoreboard JSON instead of scanning directories")
    parser.add_argument("--json-out", type=Path, help="Write structured scoreboard JSON to this path")
    parser.add_argument("--markdown-out", type=Path, help="Write Markdown scoreboard to this path (e.g. docs/perf/SCOREBOARD.md)")
    parser.add_argument("--compare-baseline", type=Path, help="Compare SexOS metrics against a baseline scoreboard JSON")
    parser.add_argument("--threshold-pct", type=float, default=10.0, help="Max allowed regression percentage (default: 10.0)")
    parser.add_argument("--fail-on-regression", action="store_true", help="Exit 1 if any metric regresses past --threshold-pct")
    parser.add_argument("--run-kvm", action="store_true", help="Execute KVM benchmark runs before aggregating")
    parser.add_argument("--dry-run", action="store_true", help="With --run-kvm, print command plan without executing")
    parser.add_argument("--iso", type=Path, help="SexOS ISO path (for --run-kvm)")
    parser.add_argument("--source-disk", type=Path, help="Blank NVMe disk image (for --run-kvm)")
    parser.add_argument("--linux-kernel", type=Path, help="Linux vmlinuz path (for --run-kvm)")
    parser.add_argument("--linux-mods", type=Path, help="Optional Linux NVMe modules directory")
    parser.add_argument("--work-dir", type=Path, default=Path("/tmp/sexos-kvm-scoreboard"), help="Working directory for --run-kvm")
    parser.add_argument("--runs", type=int, default=3, help="Number of runs per config for median aggregation (default: 3)")
    args = parser.parse_args(argv)

    if args.run_kvm:
        if not (args.iso and args.source_disk and args.linux_kernel):
            parser.error("--run-kvm requires --iso, --source-disk, and --linux-kernel")
        plan = build_kvm_command_plan(args.iso, args.source_disk, args.linux_kernel, args.work_dir, args.runs, args.linux_mods)
        if args.dry_run:
            print(json.dumps(plan, indent=2))
            return 0
        for step in plan:
            env = dict(os.environ)
            env.update(step["env"])
            print(f"[scoreboard] running {step['label']}: {' '.join(step['cmd'])}", flush=True)
            subprocess.run(step["cmd"], env=env, check=True)
        args.sexos_dir = args.work_dir / "sexos"
        args.linux_dir = args.work_dir / "linux"

    if args.input_json:
        scoreboard = json.loads(args.input_json.read_text())
    else:
        sexos_data = _ingest_os_dir(args.sexos_dir, "sexos") if args.sexos_dir else {}
        linux_data = _ingest_os_dir(args.linux_dir, "linux") if args.linux_dir else {}
        desktop_overrides: Dict[str, Any] = {}
        if args.sexos_dir and (args.sexos_dir / "desktop-metrics.json").exists():
            desktop_overrides.update(json.loads((args.sexos_dir / "desktop-metrics.json").read_text()))
        if args.desktop_json:
            desktop_overrides.update(json.loads(args.desktop_json.read_text()))
        scoreboard = build_scoreboard(
            sexos_kvm=sexos_data,
            linux_kvm=linux_data,
            desktop_overrides=desktop_overrides,
        )

    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(scoreboard, indent=2) + "\n")

    if args.markdown_out:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_out.write_text(render_markdown(scoreboard))

    if args.compare_baseline:
        base_doc = json.loads(args.compare_baseline.read_text())
        passed, findings = detect_regressions(
            scoreboard.get("metrics", {}),
            base_doc.get("metrics", {}),
            threshold_pct=args.threshold_pct,
        )
        d_passed, d_findings = detect_desktop_regressions(
            scoreboard.get("desktop_metrics", {}),
            base_doc.get("desktop_metrics", {}),
            threshold_pct=args.threshold_pct,
        )
        for f in findings + d_findings:
            if f["status"] != "PENDING":
                print(
                    f"[scoreboard.check] {f['status']:10s} {f['metric']:32s} "
                    f"baseline={f['baseline']} current={f['current']} delta={f['delta_pct']:+.2f}%"
                )
        if args.fail_on_regression and not (passed and d_passed):
            return 1

    if not args.json_out and not args.markdown_out and not args.compare_baseline:
        print(json.dumps(scoreboard, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
