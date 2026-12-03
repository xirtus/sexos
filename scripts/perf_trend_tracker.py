#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Multi-Wave Performance Trend Tracker for SexOS.

Records and appends wave-by-wave engineering & performance snapshots into
`docs/perf/trends.json` (schema v1) and generates an executive trend report
`docs/perf/TRENDS.md` with wave-over-wave deltas and ASCII sparklines for:
  1. Kernel non-blank lines & budget headroom (`kernel/src` vs `KERNEL_LINE_BUDGET`)
  2. Desktop UI & interactive responsiveness (`sexdisplay` alpha/blur, `sex-vt` 160x48,
     Vellum 1080p PDF, `sex-pdx` SWAR ELF scan MB/s)
  3. Fuzz target & seed corpus counts (`fuzz/Cargo.toml` + `fuzz/seeds/`)
  4. Handoff ledger & automated test counts (`docs/handoff/ledger/`, `scripts/tests/`)
  5. Core OS-vs-Linux KVM scoreboard metrics (when measured)

Stdlib-only CLI supporting live workspace collection, historical git commit
extraction, idempotent upsert by `wave_id`, and deterministic Markdown rendering.
"""
from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import tomllib
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Mapping, Optional, Sequence, Tuple

SCRIPT_DIR = Path(__file__).resolve().parent
DEFAULT_ROOT = SCRIPT_DIR.parent
DEFAULT_TRENDS_JSON = Path("docs/perf/trends.json")
DEFAULT_TRENDS_MD = Path("docs/perf/TRENDS.md")
DEFAULT_LEDGER_PREFIX = "2026-12-02-"

SCHEMA_VERSION = 1

# Pure-ASCII sparkline ramp (8 ascending levels, all printable non-space ASCII).
SPARK_CHARS = "_.-:=+*#"
SPARK_MISSING = "?"

KERNEL_BUDGET_RE = re.compile(r"^\s*KERNEL_LINE_BUDGET\s*=\s*([0-9_]+)\b", re.MULTILINE)
TEST_METHOD_RE = re.compile(r"^\s*def\s+test_\w+\s*\(", re.MULTILINE)
NUM_RE = re.compile(r"-?[0-9][0-9,]*(?:\.[0-9]+)?")


@dataclass(frozen=True)
class DesktopMetricMeta:
    key: str
    component: str
    label: str
    unit: str
    better: str  # "lower" or "higher"
    budget_text: str
    precision: int
    match_tokens: Tuple[str, ...]


DESKTOP_METRICS: Tuple[DesktopMetricMeta, ...] = (
    DesktopMetricMeta(
        key="sexdisplay_alpha_over_1080p_ms",
        component="sexdisplay",
        label="1080p SIMD alpha-over frame time",
        unit="ms",
        better="lower",
        budget_text="<= 4.0 ms",
        precision=2,
        match_tokens=("alpha-over",),
    ),
    DesktopMetricMeta(
        key="sexdisplay_glass_blur_1080p_ms",
        component="sexdisplay",
        label="1080p SIMD glass-blur frame time",
        unit="ms",
        better="lower",
        budget_text="<= 8.0 ms",
        precision=2,
        match_tokens=("glass-blur",),
    ),
    DesktopMetricMeta(
        key="sex_vt_full_frame_160x48_ms",
        component="sex-vt",
        label="sex-vt 160x48 full-frame render",
        unit="ms",
        better="lower",
        budget_text="<= 8.0 ms",
        precision=2,
        match_tokens=("160x48",),
    ),
    DesktopMetricMeta(
        key="vellum_pdf_1080p_render_ms",
        component="vellum (apps/pdf)",
        label="Vellum 1080p PDF page render",
        unit="ms",
        better="lower",
        budget_text="<= 50.0 ms",
        precision=2,
        match_tokens=("vellum", "pdf"),
    ),
    DesktopMetricMeta(
        key="swar_elf_scan_mb_s",
        component="sex-pdx",
        label="SWAR ELF opcode scan throughput",
        unit="MB/s",
        better="higher",
        budget_text=">= 2,000 MB/s",
        precision=1,
        match_tokens=("swar", "elf"),
    ),
)


@dataclass(frozen=True)
class KvmMetricMeta:
    key: str
    label: str
    unit: str
    better: str
    precision: int


KVM_METRICS: Tuple[KvmMetricMeta, ...] = (
    KvmMetricMeta("null_syscall_1c", "Null syscall (1 core)", "cycles/call", "lower", 1),
    KvmMetricMeta("ipc_roundtrip_1c", "IPC round-trip (1 core)", "cycles/trip", "lower", 1),
    KvmMetricMeta("ipc_roundtrip_4c", "IPC round-trip (4 cores)", "cycles/trip", "lower", 1),
    KvmMetricMeta("file_create_1c", "File create (1 core)", "cycles/op", "lower", 1),
    KvmMetricMeta("file_stat_1c", "File stat (1 core)", "cycles/call", "lower", 1),
    KvmMetricMeta("file_read_4k_1c", "File 4K read (1 core)", "cycles/read", "lower", 1),
    KvmMetricMeta("file_create_4c", "File create (4 cores)", "cycles/op", "lower", 1),
    KvmMetricMeta("file_stat_4c", "File stat (4 cores)", "cycles/call", "lower", 1),
    KvmMetricMeta("file_read_4k_4c", "File 4K read (4 cores)", "cycles/read", "lower", 1),
    KvmMetricMeta("app_launch_first_frame", "App launch to first frame", "ms", "lower", 1),
    KvmMetricMeta("boot_to_desktop", "Boot to desktop", "ms", "lower", 1),
    KvmMetricMeta("loopback_tcp_throughput", "Loopback TCP throughput", "MiB/s", "higher", 1),
    KvmMetricMeta("idle_wakeups_per_s", "Idle wakeups per second", "wakeups/s", "lower", 1),
    KvmMetricMeta("climax_compute_ratio", "Climax compute ratio (SexOS/Linux)", "%", "higher", 1),
    KvmMetricMeta("climax_cache_ratio", "Climax cache ratio (SexOS/Linux)", "%", "higher", 1),
)

KVM_METRIC_BY_LABEL: Dict[str, str] = {m.label.lower(): m.key for m in KVM_METRICS}
KVM_METRIC_BY_LABEL["climax compute ratio (sexos / linux)"] = "climax_compute_ratio"
KVM_METRIC_BY_LABEL["climax cache/memory ratio (sexos / linux)"] = "climax_cache_ratio"

# Historical wave definitions for `seed-history` (verified commits on this repo).
HISTORICAL_WAVES: Tuple[Dict[str, Any], ...] = (
    {
        "wave_id": "baseline",
        "label": "Baseline (origin/master)",
        "git_rev": "236e25a3a",
        "git_branch": "origin/master",
        # Pre-SIMD scalar / byte-scan baselines documented in docs/perf/SCOREBOARD.md
        # and scripts/sexos_vs_linux_scoreboard.py (VERIFIED_WAVE1_DESKTOP_METRICS).
        "desktop_overrides": {
            "sexdisplay_alpha_over_1080p_ms": 1.32,
            "sexdisplay_glass_blur_1080p_ms": 8.02,
            "sex_vt_full_frame_160x48_ms": None,
            "vellum_pdf_1080p_render_ms": None,
            "swar_elf_scan_mb_s": 982.3,
        },
        "kvm_tcg_baselines": 8,
    },
    {
        "wave_id": "wave1",
        "label": "Wave 1",
        "git_rev": "777a42af3",
        "git_branch": "next-wave/integrated",
        # Wave 1 host release microbenchmark measurements (L1/L3/L6/L8 ledgers).
        "desktop_overrides": {
            "sexdisplay_alpha_over_1080p_ms": 0.51,
            "sexdisplay_glass_blur_1080p_ms": 4.29,
            "sex_vt_full_frame_160x48_ms": 1.52,
            "vellum_pdf_1080p_render_ms": 20.0,
            "swar_elf_scan_mb_s": 6253.2,
        },
    },
    {
        "wave_id": "wave2",
        "label": "Wave 2",
        "git_rev": "88cc61856",
        "git_branch": "next-wave/integrated",
    },
    {
        "wave_id": "wave3",
        "label": "Wave 3",
        "git_rev": "c8885106e",
        "git_branch": "next-wave/integrated",
    },
)


def utc_now_iso() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def _strip_md_emphasis(text: str) -> str:
    return text.replace("**", "").replace("*", "").replace("`", "").strip()


def _parse_first_float(text: str) -> Optional[float]:
    cleaned = _strip_md_emphasis(text)
    if not cleaned or "pending" in cleaned.lower() or cleaned in ("-", "—", "N/A"):
        return None
    m = NUM_RE.search(cleaned)
    if not m:
        return None
    return float(m.group(0).replace(",", ""))


def _extract_section(markdown: str, heading_prefix: str) -> str:
    pattern = re.compile(
        rf"^##\s+{re.escape(heading_prefix)}[^\n]*\n(.*?)(?=^##\s+|\Z)",
        re.MULTILINE | re.DOTALL,
    )
    match = pattern.search(markdown)
    return match.group(1) if match else ""


def _parse_markdown_table(section_text: str) -> List[Dict[str, str]]:
    lines = [line.strip() for line in section_text.splitlines()]
    table_lines: List[str] = []
    in_table = False
    for line in lines:
        if line.startswith("|") and line.endswith("|"):
            table_lines.append(line)
            in_table = True
        elif in_table:
            break
    if len(table_lines) < 3:
        return []
    headers = [cell.strip() for cell in table_lines[0].strip("|").split("|")]
    rows: List[Dict[str, str]] = []
    for raw_row in table_lines[2:]:
        cells = [cell.strip() for cell in raw_row.strip("|").split("|")]
        if len(cells) < len(headers):
            cells.extend([""] * (len(headers) - len(cells)))
        rows.append(dict(zip(headers, cells)))
    return rows


def parse_scoreboard_markdown(markdown: str) -> Tuple[Dict[str, Optional[float]], Dict[str, Any]]:
    """Extract Desktop UI numeric metrics and KVM headline metrics from SCOREBOARD.md."""
    desktop: Dict[str, Optional[float]] = {m.key: None for m in DESKTOP_METRICS}

    desktop_section = _extract_section(markdown, "Desktop UI & Interactive Responsiveness Metrics")
    for row in _parse_markdown_table(desktop_section):
        metric_name = _strip_md_emphasis(row.get("Metric", "")).lower()
        measured_cell = ""
        for k, v in row.items():
            if k.lower().startswith("measured"):
                measured_cell = v
                break
        val = _parse_first_float(measured_cell)
        for spec in DESKTOP_METRICS:
            if all(tok in metric_name for tok in spec.match_tokens):
                desktop[spec.key] = val
                break

    headline_section = _extract_section(markdown, "Headline 8-Metric Scoreboard")
    headline_rows = _parse_markdown_table(headline_section)
    kvm_total = len(headline_rows)
    kvm_measured = 0
    tcg_baselines = 0
    kvm_metrics: Dict[str, float] = {}

    for row in headline_rows:
        metric_label = _strip_md_emphasis(row.get("Metric", "")).lower()
        sexos_cell = _strip_md_emphasis(row.get("SexOS (KVM Med-of-3)", ""))
        status_cell = _strip_md_emphasis(row.get("Status", "")).lower()
        tcg_cell = _strip_md_emphasis(row.get("Verified TCG Baseline", ""))
        if tcg_cell and tcg_cell not in ("—", "-", "N/A"):
            tcg_baselines += 1
        if "pending" not in status_cell and "pending" not in sexos_cell.lower():
            val = _parse_first_float(sexos_cell)
            if val is not None:
                kvm_measured += 1
                key = KVM_METRIC_BY_LABEL.get(metric_label)
                if key:
                    kvm_metrics[key] = val

    kvm = {
        "headline_measured": kvm_measured,
        "headline_total": kvm_total if kvm_total > 0 else len(KVM_METRICS),
        "tcg_baselines": tcg_baselines,
        "metrics": kvm_metrics,
    }
    return desktop, kvm


def parse_scoreboard_json_file(path: Path) -> Tuple[Dict[str, Optional[float]], Dict[str, Any]]:
    """Extract Desktop UI and KVM metrics from `sexos_vs_linux_scoreboard.py --json-out`."""
    data = json.loads(path.read_text(encoding="utf-8"))
    desktop: Dict[str, Optional[float]] = {m.key: None for m in DESKTOP_METRICS}

    raw_desktop = data.get("desktop_ui") or data.get("desktop_metrics")
    if isinstance(raw_desktop, Mapping):
        for spec in DESKTOP_METRICS:
            entry = raw_desktop.get(spec.key)
            if isinstance(entry, (int, float)):
                desktop[spec.key] = float(entry)
            elif isinstance(entry, Mapping):
                for field in ("measured", "value"):
                    if isinstance(entry.get(field), (int, float)):
                        desktop[spec.key] = float(entry[field])
                        break
    elif isinstance(raw_desktop, list):
        for entry in raw_desktop:
            if not isinstance(entry, Mapping):
                continue
            eid = entry.get("id") or entry.get("key")
            if eid in desktop:
                for field in ("measured", "value"):
                    if isinstance(entry.get(field), (int, float)):
                        desktop[str(eid)] = float(entry[field])
                        break

    kvm_metrics: Dict[str, float] = {}
    tcg_baselines = 0
    raw_headline = data.get("headline") or data.get("metrics") or []
    headline_total = len(KVM_METRICS)
    if isinstance(raw_headline, list) and raw_headline:
        headline_total = len(raw_headline)
        for row in raw_headline:
            if not isinstance(row, Mapping):
                continue
            mid = str(row.get("id", ""))
            if row.get("tcg_baseline") is not None:
                tcg_baselines += 1
            val = row.get("sexos_kvm")
            if val is None:
                val = row.get("sexos")
            if isinstance(val, (int, float)) and mid:
                kvm_metrics[mid] = float(val)
    elif isinstance(raw_headline, Mapping):
        headline_total = len(raw_headline) or len(KVM_METRICS)
        for mid, row in raw_headline.items():
            if isinstance(row, (int, float)):
                kvm_metrics[str(mid)] = float(row)
            elif isinstance(row, Mapping):
                if row.get("tcg_baseline") is not None:
                    tcg_baselines += 1
                val = row.get("sexos_kvm")
                if val is None:
                    val = row.get("sexos")
                if isinstance(val, (int, float)):
                    kvm_metrics[str(mid)] = float(val)

    kvm = {
        "headline_measured": len(kvm_metrics),
        "headline_total": headline_total,
        "tcg_baselines": tcg_baselines,
        "metrics": kvm_metrics,
    }
    return desktop, kvm


def _run_git(root: Path, args: Sequence[str]) -> Optional[str]:
    try:
        proc = subprocess.run(
            ["git", *args],
            cwd=root,
            capture_output=True,
            text=True,
            check=True,
            timeout=30,
        )
        return proc.stdout
    except (OSError, subprocess.SubprocessError):
        return None


def _git_show_text(root: Path, rev: str, rel_path: str) -> Optional[str]:
    return _run_git(root, ["show", f"{rev}:{rel_path}"])


def _git_ls_tree(root: Path, rev: str, prefix: str) -> List[str]:
    out = _run_git(root, ["ls-tree", "-r", "--name-only", rev, prefix])
    if not out:
        return []
    return [line.strip() for line in out.splitlines() if line.strip()]


def _parse_kernel_budget(text: Optional[str]) -> Optional[int]:
    if not text:
        return None
    m = KERNEL_BUDGET_RE.search(text)
    if not m:
        return None
    return int(m.group(1).replace("_", ""))


def _build_kernel_section(non_blank_lines: int, budget: Optional[int], rust_file_count: int) -> Dict[str, Any]:
    headroom = (budget - non_blank_lines) if budget is not None else None
    util = round((non_blank_lines / budget) * 100.0, 2) if (budget and budget > 0) else None
    return {
        "non_blank_lines": non_blank_lines,
        "budget": budget,
        "headroom_lines": headroom,
        "utilization_pct": util,
        "rust_file_count": rust_file_count,
    }


def _apply_desktop_overrides(
    desktop: Dict[str, Optional[float]],
    overrides: Optional[Mapping[str, Optional[float]]],
) -> Dict[str, Optional[float]]:
    merged = {m.key: desktop.get(m.key) for m in DESKTOP_METRICS}
    if overrides:
        for k, v in overrides.items():
            if k in merged:
                merged[k] = float(v) if isinstance(v, (int, float)) else None
    return merged


def collect_live_snapshot(
    root: Path,
    wave_id: str,
    label: Optional[str] = None,
    scoreboard_json: Optional[Path] = None,
    desktop_overrides: Optional[Mapping[str, Optional[float]]] = None,
    ledger_prefix: str = DEFAULT_LEDGER_PREFIX,
    timestamp: Optional[str] = None,
) -> Dict[str, Any]:
    """Collect a performance & engineering trend snapshot from the live working tree."""
    root = root.resolve()

    # Git metadata
    git_rev = (_run_git(root, ["rev-parse", "--short", "HEAD"]) or "").strip() or None
    git_branch = (_run_git(root, ["rev-parse", "--abbrev-ref", "HEAD"]) or "").strip() or None
    commit_subject = (_run_git(root, ["show", "-s", "--format=%s", "HEAD"]) or "").strip() or None

    # 1. Kernel non-blank lines & budget
    guardrails_path = root / "scripts/tests/test_kernel_design_guardrails.py"
    budget = _parse_kernel_budget(
        guardrails_path.read_text(encoding="utf-8", errors="replace") if guardrails_path.is_file() else None
    )
    kernel_src = root / "kernel/src"
    rs_files = sorted(p for p in kernel_src.rglob("*.rs") if p.is_file()) if kernel_src.is_dir() else []
    non_blank = 0
    for path in rs_files:
        non_blank += sum(
            1 for line in path.read_text(encoding="utf-8", errors="replace").splitlines() if line.strip()
        )
    kernel_data = _build_kernel_section(non_blank, budget, len(rs_files))

    # 2 & 5. Desktop UI & KVM Scoreboard
    desktop: Dict[str, Optional[float]] = {m.key: None for m in DESKTOP_METRICS}
    kvm: Dict[str, Any] = {
        "headline_measured": 0,
        "headline_total": len(KVM_METRICS),
        "tcg_baselines": 0,
        "metrics": {},
    }
    scoreboard_md_path = root / "docs/perf/SCOREBOARD.md"
    if scoreboard_md_path.is_file():
        desktop, kvm = parse_scoreboard_markdown(scoreboard_md_path.read_text(encoding="utf-8", errors="replace"))
    if scoreboard_json is not None and scoreboard_json.is_file():
        json_desktop, json_kvm = parse_scoreboard_json_file(scoreboard_json)
        for k, v in json_desktop.items():
            if v is not None:
                desktop[k] = v
        if json_kvm["headline_measured"] > 0 or kvm["headline_measured"] == 0:
            kvm = json_kvm
    desktop = _apply_desktop_overrides(desktop, desktop_overrides)

    # 3. Fuzz targets & seeds
    cargo_path = root / "fuzz/Cargo.toml"
    seeds_root = root / "fuzz/seeds"
    target_names: List[str] = []
    if cargo_path.is_file():
        try:
            manifest = tomllib.loads(cargo_path.read_text(encoding="utf-8"))
            for entry in manifest.get("bin", []):
                name = str(entry.get("name", "")).strip()
                if name:
                    target_names.append(name)
        except (OSError, tomllib.TOMLDecodeError):
            pass
    seeded_count = 0
    total_seed_files = 0
    for name in target_names:
        seed_dir = seeds_root / name
        if seed_dir.is_dir():
            files = [p for p in seed_dir.rglob("*") if p.is_file()]
            if files:
                seeded_count += 1
                total_seed_files += len(files)

    # 4. Handoff ledgers & automated tests
    ledger_dir = root / "docs/handoff/ledger"
    all_ledgers = sorted(p for p in ledger_dir.glob("*.md") if p.is_file()) if ledger_dir.is_dir() else []
    recent_ledgers = [p for p in all_ledgers if p.name.startswith(ledger_prefix)]

    tests_dir = root / "scripts/tests"
    test_files = (
        sorted(p for p in tests_dir.glob("test_*.py") if p.is_file()) if tests_dir.is_dir() else []
    )
    test_methods = 0
    for tf in test_files:
        text = tf.read_text(encoding="utf-8", errors="replace")
        test_methods += len(TEST_METHOD_RE.findall(text))

    return {
        "wave_id": wave_id,
        "label": label or wave_id,
        "git_rev": git_rev,
        "git_branch": git_branch,
        "timestamp": timestamp or utc_now_iso(),
        "commit_subject": commit_subject,
        "kernel": kernel_data,
        "desktop_ui": desktop,
        "fuzz": {
            "target_count": len(target_names),
            "seeded_target_count": seeded_count,
            "total_seed_files": total_seed_files,
        },
        "handoff": {
            "total_ledger_files": len(all_ledgers),
            "recent_wave_ledgers": len(recent_ledgers),
        },
        "tests": {
            "test_file_count": len(test_files),
            "test_method_count": test_methods,
        },
        "kvm": kvm,
    }


def collect_git_snapshot(
    root: Path,
    git_rev: str,
    wave_id: str,
    label: Optional[str] = None,
    git_branch: Optional[str] = None,
    desktop_overrides: Optional[Mapping[str, Optional[float]]] = None,
    kvm_tcg_baselines: Optional[int] = None,
    ledger_prefix: str = DEFAULT_LEDGER_PREFIX,
) -> Dict[str, Any]:
    """Collect a verified snapshot directly from a historical git commit."""
    root = root.resolve()
    meta_out = _run_git(root, ["show", "-s", "--format=%h|%cI|%s", git_rev])
    if not meta_out:
        raise ValueError(f"Git revision not found: {git_rev}")
    parts = meta_out.strip().split("|", 2)
    short_rev = parts[0] if len(parts) > 0 else git_rev
    commit_iso = parts[1] if len(parts) > 1 else utc_now_iso()
    subject = parts[2] if len(parts) > 2 else None

    # Normalize commit timestamp to UTC Z when possible.
    try:
        dt = datetime.fromisoformat(commit_iso)
        timestamp = dt.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    except ValueError:
        timestamp = commit_iso

    # 1. Kernel non-blank lines & budget
    guardrails_text = _git_show_text(root, git_rev, "scripts/tests/test_kernel_design_guardrails.py")
    budget = _parse_kernel_budget(guardrails_text)
    rs_files = [f for f in _git_ls_tree(root, git_rev, "kernel/src") if f.endswith(".rs")]
    non_blank = 0
    for f in rs_files:
        txt = _git_show_text(root, git_rev, f) or ""
        non_blank += sum(1 for ln in txt.splitlines() if ln.strip())
    kernel_data = _build_kernel_section(non_blank, budget, len(rs_files))

    # 2 & 5. Desktop UI & KVM Scoreboard
    desktop: Dict[str, Optional[float]] = {m.key: None for m in DESKTOP_METRICS}
    kvm: Dict[str, Any] = {
        "headline_measured": 0,
        "headline_total": len(KVM_METRICS),
        "tcg_baselines": kvm_tcg_baselines if kvm_tcg_baselines is not None else 0,
        "metrics": {},
    }
    sb_text = _git_show_text(root, git_rev, "docs/perf/SCOREBOARD.md")
    if sb_text:
        desktop, kvm = parse_scoreboard_markdown(sb_text)
        if kvm_tcg_baselines is not None and kvm["tcg_baselines"] == 0:
            kvm["tcg_baselines"] = kvm_tcg_baselines
    desktop = _apply_desktop_overrides(desktop, desktop_overrides)

    # 3. Fuzz targets & seeds
    cargo_text = _git_show_text(root, git_rev, "fuzz/Cargo.toml")
    target_names: List[str] = []
    if cargo_text:
        try:
            manifest = tomllib.loads(cargo_text)
            for entry in manifest.get("bin", []):
                name = str(entry.get("name", "")).strip()
                if name:
                    target_names.append(name)
        except tomllib.TOMLDecodeError:
            pass
    seed_paths = _git_ls_tree(root, git_rev, "fuzz/seeds")
    target_set = set(target_names)
    seeded_targets = set()
    total_seed_files = 0
    for sp in seed_paths:
        segs = sp.split("/")
        if len(segs) >= 4 and segs[2] in target_set:
            seeded_targets.add(segs[2])
            total_seed_files += 1

    # 4. Handoff ledgers & automated tests
    all_ledgers = [
        f
        for f in _git_ls_tree(root, git_rev, "docs/handoff/ledger")
        if f.endswith(".md") and f.count("/") == 3
    ]
    recent_ledgers = [f for f in all_ledgers if f.split("/")[-1].startswith(ledger_prefix)]

    test_files = [
        f
        for f in _git_ls_tree(root, git_rev, "scripts/tests")
        if f.count("/") == 2 and f.split("/")[-1].startswith("test_") and f.endswith(".py")
    ]
    test_methods = 0
    for tf in test_files:
        txt = _git_show_text(root, git_rev, tf) or ""
        test_methods += len(TEST_METHOD_RE.findall(txt))

    return {
        "wave_id": wave_id,
        "label": label or wave_id,
        "git_rev": short_rev,
        "git_branch": git_branch,
        "timestamp": timestamp,
        "commit_subject": subject,
        "kernel": kernel_data,
        "desktop_ui": desktop,
        "fuzz": {
            "target_count": len(target_names),
            "seeded_target_count": len(seeded_targets),
            "total_seed_files": total_seed_files,
        },
        "handoff": {
            "total_ledger_files": len(all_ledgers),
            "recent_wave_ledgers": len(recent_ledgers),
        },
        "tests": {
            "test_file_count": len(test_files),
            "test_method_count": test_methods,
        },
        "kvm": kvm,
    }


def load_trends(path: Path) -> Dict[str, Any]:
    """Load `docs/perf/trends.json` or initialize an empty schema-v1 payload."""
    if not path.is_file():
        return {
            "schema_version": SCHEMA_VERSION,
            "updated_at": utc_now_iso(),
            "waves": [],
        }
    data = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(data, dict) or not isinstance(data.get("waves"), list):
        raise ValueError(f"Invalid trends JSON structure in {path}")
    data.setdefault("schema_version", SCHEMA_VERSION)
    data.setdefault("updated_at", utc_now_iso())
    return data


def upsert_snapshot(
    trends: Dict[str, Any],
    snapshot: Mapping[str, Any],
    replace_existing: bool = True,
) -> Tuple[Dict[str, Any], str]:
    """Insert or update a wave snapshot deduplicated by `wave_id`.

    Returns `(updated_trends, action)` where `action` is `'appended'`, `'updated'`, or `'skipped'`.
    """
    wave_id = str(snapshot.get("wave_id", "")).strip()
    if not wave_id:
        raise ValueError("Snapshot must include a non-empty 'wave_id'")

    waves: List[Dict[str, Any]] = list(trends.get("waves", []))
    snap_copy = json.loads(json.dumps(snapshot))

    for idx, existing in enumerate(waves):
        if str(existing.get("wave_id", "")).strip() == wave_id:
            if not replace_existing:
                return trends, "skipped"
            waves[idx] = snap_copy
            return {
                "schema_version": SCHEMA_VERSION,
                "updated_at": utc_now_iso(),
                "waves": waves,
            }, "updated"

    waves.append(snap_copy)
    return {
        "schema_version": SCHEMA_VERSION,
        "updated_at": utc_now_iso(),
        "waves": waves,
    }, "appended"


def save_trends(path: Path, trends: Mapping[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(trends, indent=2, sort_keys=False) + "\n", encoding="utf-8")


def render_sparkline(values: Sequence[Optional[float]]) -> str:
    """Render a pure-ASCII sparkline for a numeric series (`_` low -> `#` high, `?` missing)."""
    nums = [float(v) for v in values if v is not None]
    if not nums:
        return "-"
    lo = min(nums)
    hi = max(nums)
    levels = len(SPARK_CHARS) - 1
    out: List[str] = []
    for v in values:
        if v is None:
            out.append(SPARK_MISSING)
            continue
        fv = float(v)
        if hi == lo:
            idx = levels // 2
        else:
            norm = (fv - lo) / (hi - lo)
            idx = int(round(norm * levels))
            idx = max(0, min(levels, idx))
        out.append(SPARK_CHARS[idx])
    return "".join(out)


def format_number(value: Optional[float], precision: int = 0, unit: str = "") -> str:
    if value is None:
        return "—"
    if precision == 0:
        num = f"{int(round(value)):,}"
    else:
        num = f"{float(value):,.{precision}f}"
    return f"{num} {unit}".strip() if unit else num


def format_delta(
    prev: Optional[float],
    curr: Optional[float],
    *,
    unit: str = "",
    better: str = "higher",
    precision: int = 0,
    include_pct: bool = True,
) -> str:
    """Format a wave-over-wave delta string with sign, optional percentage, and trend tag."""
    if prev is None or curr is None:
        return "—"
    diff = float(curr) - float(prev)
    eps = 1e-9 if precision > 0 else 0.5
    if abs(diff) < eps:
        zero_str = f"0.{ '0' * precision }" if precision > 0 else "0"
        unit_suffix = f" {unit}" if unit else ""
        return f"{zero_str}{unit_suffix} (0.0%)" if include_pct else f"{zero_str}{unit_suffix}"

    sign = "+" if diff > 0 else "-"
    abs_diff = abs(diff)
    if precision == 0:
        mag = f"{int(round(abs_diff)):,}"
    else:
        mag = f"{abs_diff:,.{precision}f}"
    unit_suffix = f" {unit}" if unit else ""
    base = f"{sign}{mag}{unit_suffix}"

    if include_pct and abs(float(prev)) > 1e-12:
        pct = (diff / abs(float(prev))) * 100.0
        base = f"{base} ({pct:+.1f}%)"

    if better == "higher":
        tag = "better" if diff > 0 else "worse"
        return f"{base} [{tag}]"
    if better == "lower":
        tag = "better" if diff < 0 else "worse"
        return f"{base} [{tag}]"
    return base


def _get_nested(wave: Mapping[str, Any], *keys: str) -> Optional[float]:
    cur: Any = wave
    for k in keys:
        if not isinstance(cur, Mapping):
            return None
        cur = cur.get(k)
    if isinstance(cur, (int, float)) and not isinstance(cur, bool):
        return float(cur)
    return None


def _latest_and_prev(values: Sequence[Optional[float]]) -> Tuple[Optional[float], Optional[float], Optional[float]]:
    """Return `(first_non_null, prev_before_latest, latest)`."""
    first = next((v for v in values if v is not None), None)
    latest = values[-1] if values else None
    prev = values[-2] if len(values) >= 2 else None
    return first, prev, latest


def render_markdown_report(trends: Mapping[str, Any]) -> str:
    """Render the executive Markdown trend report (`docs/perf/TRENDS.md`)."""
    waves: List[Dict[str, Any]] = list(trends.get("waves", []))
    schema_v = trends.get("schema_version", SCHEMA_VERSION)
    updated_at = trends.get("updated_at", utc_now_iso())

    lines: List[str] = [
        "# SexOS Multi-Wave Performance & Engineering Trends",
        "",
        "> **Machine-generated by [`scripts/perf_trend_tracker.py`](../../scripts/perf_trend_tracker.py).**",
        f"> Source: [`docs/perf/trends.json`](./trends.json) (schema v`{schema_v}`, `{len(waves)}` snapshots, updated `{updated_at}`).",
        f"> ASCII sparkline scale: `{SPARK_CHARS}` (low -> high), `{SPARK_MISSING}` = not measured.",
        "",
    ]

    if not waves:
        lines.append("_No wave snapshots recorded yet. Run `python3 scripts/perf_trend_tracker.py record --wave-id wave1`._")
        return "\n".join(lines) + "\n"

    wave_headers = [f"{w.get('label', w['wave_id'])} (`{w.get('git_rev') or 'n/a'}`)" for w in waves]
    latest_w = waves[-1]
    prev_w = waves[-2] if len(waves) >= 2 else None
    first_w = waves[0]

    # Executive Summary
    lines.extend(
        [
            "## Executive Summary",
            "",
            f"- **Tracked Waves:** `{len(waves)}` ({' -> '.join(str(w.get('label', w['wave_id'])) for w in waves)})",
            f"- **Latest Snapshot:** **{latest_w.get('label', latest_w['wave_id'])}** @ `{latest_w.get('git_rev') or 'n/a'}` (`{latest_w.get('timestamp') or 'n/a'}`)",
            "",
            "| Dimension | Metric | Baseline | Latest | Latest WoW Delta | Cumulative Delta | Trend |",
            "| :--- | :--- | :---: | :---: | :---: | :---: | :---: |",
        ]
    )

    summary_rows = [
        ("Kernel", "Non-blank Rust lines", ("kernel", "non_blank_lines"), 0, "lines", "lower"),
        ("Kernel", "Budget headroom", ("kernel", "headroom_lines"), 0, "lines", "higher"),
        ("Desktop UI", "sexdisplay 1080p alpha-over", ("desktop_ui", "sexdisplay_alpha_over_1080p_ms"), 2, "ms", "lower"),
        ("Desktop UI", "sexdisplay 1080p glass-blur", ("desktop_ui", "sexdisplay_glass_blur_1080p_ms"), 2, "ms", "lower"),
        ("Desktop UI", "sex-pdx SWAR ELF scan", ("desktop_ui", "swar_elf_scan_mb_s"), 1, "MB/s", "higher"),
        ("Security", "Fuzz targets (seeded)", ("fuzz", "target_count"), 0, "", "higher"),
        ("Security", "Fuzz seed files", ("fuzz", "total_seed_files"), 0, "", "higher"),
        ("Quality", "Handoff ledgers (total)", ("handoff", "total_ledger_files"), 0, "", "higher"),
        ("Quality", "Automated test methods", ("tests", "test_method_count"), 0, "", "higher"),
    ]
    for dim, name, path_keys, prec, unit, better in summary_rows:
        series = [_get_nested(w, *path_keys) for w in waves]
        first_v, prev_v, latest_v = _latest_and_prev(series)
        wow = format_delta(prev_v, latest_v, unit=unit, better=better, precision=prec)
        cum = format_delta(first_v, latest_v, unit=unit, better=better, precision=prec)
        spark = f"`{render_sparkline(series)}`"
        lines.append(
            f"| {dim} | {name} | {format_number(first_v, prec, unit)} | "
            f"**{format_number(latest_v, prec, unit)}** | {wow} | {cum} | {spark} |"
        )

    # 1. Kernel Line Budget & Headroom
    lines.extend(
        [
            "",
            "---",
            "",
            "## 1. Kernel Line Budget & Headroom (`kernel/src`)",
            "",
            "| Wave | Commit | Non-Blank Lines | Budget | Headroom | Utilization | Rust Files | WoW Line Delta |",
            "| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |",
        ]
    )
    kernel_lines_series: List[Optional[float]] = []
    headroom_series: List[Optional[float]] = []
    prev_kl: Optional[float] = None
    for w in waves:
        kl = _get_nested(w, "kernel", "non_blank_lines")
        kb = _get_nested(w, "kernel", "budget")
        kh = _get_nested(w, "kernel", "headroom_lines")
        ku = _get_nested(w, "kernel", "utilization_pct")
        kf = _get_nested(w, "kernel", "rust_file_count")
        kernel_lines_series.append(kl)
        headroom_series.append(kh)
        delta_s = format_delta(prev_kl, kl, unit="lines", better="lower", precision=0)
        util_s = f"{ku:.2f}%" if ku is not None else "—"
        lines.append(
            f"| {w.get('label', w['wave_id'])} | `{w.get('git_rev') or 'n/a'}` | "
            f"{format_number(kl, 0)} | {format_number(kb, 0)} | {format_number(kh, 0)} | "
            f"{util_s} | {format_number(kf, 0)} | {delta_s} |"
        )
        prev_kl = kl

    lines.extend(
        [
            "",
            f"- **Kernel lines trend:** `{render_sparkline(kernel_lines_series)}` "
            f"(cumulative {format_delta(kernel_lines_series[0], kernel_lines_series[-1], unit='lines', better='lower', precision=0)})",
            f"- **Budget headroom trend:** `{render_sparkline(headroom_series)}` "
            f"(cumulative {format_delta(headroom_series[0], headroom_series[-1], unit='lines', better='higher', precision=0)})",
        ]
    )

    # 2. Desktop UI & Interactive Responsiveness
    lines.extend(
        [
            "",
            "---",
            "",
            "## 2. Desktop UI & Interactive Responsiveness",
            "",
            "| Component | Metric | Budget | " + " | ".join(wave_headers) + " | WoW Delta | Cumulative | Trend |",
            "| :--- | :--- | :---: | " + " | ".join(":---:" for _ in waves) + " | :---: | :---: | :---: |",
        ]
    )
    for spec in DESKTOP_METRICS:
        series = [_get_nested(w, "desktop_ui", spec.key) for w in waves]
        first_v, prev_v, latest_v = _latest_and_prev(series)
        cells = [format_number(v, spec.precision, spec.unit) for v in series]
        wow = format_delta(prev_v, latest_v, unit=spec.unit, better=spec.better, precision=spec.precision)
        cum = format_delta(first_v, latest_v, unit=spec.unit, better=spec.better, precision=spec.precision)
        spark = f"`{render_sparkline(series)}`"
        lines.append(
            f"| `{spec.component}` | {spec.label} | {spec.budget_text} | "
            + " | ".join(cells)
            + f" | {wow} | {cum} | {spark} |"
        )

    # 3. Fuzz Targets & Seed Corpus
    lines.extend(
        [
            "",
            "---",
            "",
            "## 3. Fuzz Target & Seed Corpus Growth",
            "",
            "| Metric | " + " | ".join(wave_headers) + " | WoW Delta | Cumulative | Trend |",
            "| :--- | " + " | ".join(":---:" for _ in waves) + " | :---: | :---: | :---: |",
        ]
    )
    for label, key in (
        ("Fuzz targets (`fuzz/Cargo.toml`)", "target_count"),
        ("Seeded targets (`fuzz/seeds/`)", "seeded_target_count"),
        ("Total seed files", "total_seed_files"),
    ):
        series = [_get_nested(w, "fuzz", key) for w in waves]
        first_v, prev_v, latest_v = _latest_and_prev(series)
        cells = [format_number(v, 0) for v in series]
        wow = format_delta(prev_v, latest_v, better="higher", precision=0)
        cum = format_delta(first_v, latest_v, better="higher", precision=0)
        spark = f"`{render_sparkline(series)}`"
        lines.append(f"| {label} | " + " | ".join(cells) + f" | {wow} | {cum} | {spark} |")

    # 4. Handoff Ledger & Automated Tests
    lines.extend(
        [
            "",
            "---",
            "",
            "## 4. Handoff Ledger & Automated Test Counts",
            "",
            "| Metric | " + " | ".join(wave_headers) + " | WoW Delta | Cumulative | Trend |",
            "| :--- | " + " | ".join(":---:" for _ in waves) + " | :---: | :---: | :---: |",
        ]
    )
    for label, path_keys in (
        ("Total handoff ledgers (`docs/handoff/ledger/`)", ("handoff", "total_ledger_files")),
        ("Recent wave ledgers (`2026-12-02-*.md`)", ("handoff", "recent_wave_ledgers")),
        ("Automated test files (`scripts/tests/test_*.py`)", ("tests", "test_file_count")),
        ("Automated test methods (`def test_*`)", ("tests", "test_method_count")),
    ):
        series = [_get_nested(w, *path_keys) for w in waves]
        first_v, prev_v, latest_v = _latest_and_prev(series)
        cells = [format_number(v, 0) for v in series]
        wow = format_delta(prev_v, latest_v, better="higher", precision=0)
        cum = format_delta(first_v, latest_v, better="higher", precision=0)
        spark = f"`{render_sparkline(series)}`"
        lines.append(f"| {label} | " + " | ".join(cells) + f" | {wow} | {cum} | {spark} |")

    # 5. Core OS-vs-Linux KVM Scoreboard Metrics
    lines.extend(
        [
            "",
            "---",
            "",
            "## 5. Core OS-vs-Linux KVM Scoreboard Trend",
            "",
        ]
    )
    any_kvm = any(
        isinstance((w.get("kvm") or {}).get("metrics"), Mapping) and bool((w.get("kvm") or {}).get("metrics"))
        for w in waves
    )
    latest_kvm = latest_w.get("kvm") or {}
    lines.append(
        f"- **Latest KVM Coverage:** `{latest_kvm.get('headline_measured', 0)}/{latest_kvm.get('headline_total', len(KVM_METRICS))}` "
        f"headline metrics measured (`{latest_kvm.get('tcg_baselines', 0)}` verified TCG baselines in [`SCOREBOARD.md`](./SCOREBOARD.md))."
    )
    if any_kvm:
        lines.extend(
            [
                "",
                "| Metric | Unit | " + " | ".join(wave_headers) + " | WoW Delta | Trend |",
                "| :--- | :---: | " + " | ".join(":---:" for _ in waves) + " | :---: | :---: |",
            ]
        )
        for spec in KVM_METRICS:
            series = [_get_nested(w, "kvm", "metrics", spec.key) for w in waves]
            if all(v is None for v in series):
                continue
            _, prev_v, latest_v = _latest_and_prev(series)
            cells = [format_number(v, spec.precision) for v in series]
            wow = format_delta(prev_v, latest_v, unit=spec.unit, better=spec.better, precision=spec.precision)
            spark = f"`{render_sparkline(series)}`"
            lines.append(f"| {spec.label} | `{spec.unit}` | " + " | ".join(cells) + f" | {wow} | {spark} |")
    else:
        lines.append(
            "- *No `-cpu host` KVM benchmark runs ingested yet.* Once a KVM runner emits `scoreboard.json`, record it with "
            "`python3 scripts/perf_trend_tracker.py record --wave-id wave4 --scoreboard-json /tmp/kvm/scoreboard.json`."
        )

    # Reproducing
    lines.extend(
        [
            "",
            "---",
            "",
            "## Reproducing & Recording Future Waves",
            "",
            "```bash",
            "# Re-seed verified historical snapshots (Baseline, Wave 1, Wave 2, Wave 3) from git:",
            "python3 scripts/perf_trend_tracker.py seed-history",
            "",
            "# Record the current working tree as a new wave snapshot and refresh TRENDS.md:",
            "python3 scripts/perf_trend_tracker.py record \\",
            "  --wave-id wave4 \\",
            "  --label \"Wave 4\" \\",
            "  --trends-json docs/perf/trends.json \\",
            "  --markdown-out docs/perf/TRENDS.md",
            "",
            "# Re-render TRENDS.md from an existing trends.json without collecting:",
            "python3 scripts/perf_trend_tracker.py render",
            "```",
            "",
        ]
    )

    return "\n".join(lines)


def seed_historical_trends(
    root: Path,
    trends_path: Path,
    markdown_path: Optional[Path] = None,
    historical_specs: Sequence[Mapping[str, Any]] = HISTORICAL_WAVES,
) -> Dict[str, Any]:
    """Collect verified historical snapshots from git and write trends.json (+ optional TRENDS.md)."""
    trends = load_trends(trends_path)
    for spec in historical_specs:
        snap = collect_git_snapshot(
            root=root,
            git_rev=str(spec["git_rev"]),
            wave_id=str(spec["wave_id"]),
            label=str(spec.get("label", spec["wave_id"])),
            git_branch=spec.get("git_branch"),
            desktop_overrides=spec.get("desktop_overrides"),
            kvm_tcg_baselines=spec.get("kvm_tcg_baselines"),
        )
        trends, _ = upsert_snapshot(trends, snap, replace_existing=True)
    save_trends(trends_path, trends)
    if markdown_path is not None:
        markdown_path.parent.mkdir(parents=True, exist_ok=True)
        markdown_path.write_text(render_markdown_report(trends), encoding="utf-8")
    return trends


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="SexOS Multi-Wave Performance Trend Tracker (trends.json + TRENDS.md)."
    )
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT, help="Repository root directory")
    parser.add_argument(
        "--trends-json",
        type=Path,
        default=DEFAULT_TRENDS_JSON,
        help="Path to trends JSON store (default: docs/perf/trends.json)",
    )
    parser.add_argument(
        "--markdown-out",
        type=Path,
        default=DEFAULT_TRENDS_MD,
        help="Path to executive Markdown report (default: docs/perf/TRENDS.md)",
    )

    sub = parser.add_subparsers(dest="command", required=True)

    rec = sub.add_parser("record", help="Collect and upsert a wave snapshot into trends.json")
    rec.add_argument("--wave-id", required=True, help="Stable wave identifier (e.g. wave4)")
    rec.add_argument("--label", default=None, help="Human-readable wave label (default: wave-id)")
    rec.add_argument("--git-rev", default=None, help="Collect from a specific git commit instead of working tree")
    rec.add_argument("--git-branch", default=None, help="Optional branch name override when using --git-rev")
    rec.add_argument("--scoreboard-json", type=Path, default=None, help="Optional scoreboard.json for KVM metrics")
    rec.add_argument("--desktop-json", type=Path, default=None, help="Optional JSON mapping of desktop metric overrides")
    rec.add_argument("--no-overwrite", action="store_true", help="Skip if wave-id already exists")
    rec.add_argument("--no-render", action="store_true", help="Do not regenerate TRENDS.md after recording")

    sub.add_parser("render", help="Render TRENDS.md from an existing trends.json")

    seed = sub.add_parser("seed-history", help="Seed Baseline + Wave 1/2/3 verified snapshots from git history")
    seed.add_argument("--no-render", action="store_true", help="Do not regenerate TRENDS.md after seeding")

    return parser


def _resolve_under_root(root: Path, path: Path) -> Path:
    return path if path.is_absolute() else (root / path)


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)
    root = args.root.resolve()
    trends_path = _resolve_under_root(root, args.trends_json)
    md_path = _resolve_under_root(root, args.markdown_out)

    if args.command == "seed-history":
        trends = seed_historical_trends(
            root=root,
            trends_path=trends_path,
            markdown_path=None if args.no_render else md_path,
        )
        print(f"Seeded {len(trends['waves'])} historical wave snapshots into {trends_path}")
        if not args.no_render:
            print(f"Rendered {md_path}")
        return 0

    if args.command == "render":
        if not trends_path.is_file():
            print(f"Error: trends JSON not found: {trends_path}", file=sys.stderr)
            return 2
        trends = load_trends(trends_path)
        md_path.parent.mkdir(parents=True, exist_ok=True)
        md_path.write_text(render_markdown_report(trends), encoding="utf-8")
        print(f"Rendered {md_path} ({len(trends['waves'])} waves)")
        return 0

    if args.command == "record":
        desktop_overrides = None
        if args.desktop_json is not None:
            desktop_overrides = json.loads(args.desktop_json.read_text(encoding="utf-8"))

        if args.git_rev:
            snapshot = collect_git_snapshot(
                root=root,
                git_rev=args.git_rev,
                wave_id=args.wave_id,
                label=args.label,
                git_branch=args.git_branch,
                desktop_overrides=desktop_overrides,
            )
        else:
            snapshot = collect_live_snapshot(
                root=root,
                wave_id=args.wave_id,
                label=args.label,
                scoreboard_json=args.scoreboard_json,
                desktop_overrides=desktop_overrides,
            )

        trends = load_trends(trends_path)
        trends, action = upsert_snapshot(trends, snapshot, replace_existing=not args.no_overwrite)
        save_trends(trends_path, trends)
        if not args.no_render:
            md_path.parent.mkdir(parents=True, exist_ok=True)
            md_path.write_text(render_markdown_report(trends), encoding="utf-8")
        print(f"{action.capitalize()} wave '{args.wave_id}' in {trends_path} (total={len(trends['waves'])})")
        return 0

    return 1


if __name__ == "__main__":
    raise SystemExit(main())
