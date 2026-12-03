#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unified Release Readiness Dashboard & Aggregator for SexOS.

Single-command live-repo audit that aggregates:
  1. Kernel line count vs `KERNEL_LINE_BUDGET` (`scripts/tests/test_kernel_design_guardrails.py`)
  2. Desktop UI & OS-vs-Linux scoreboard summary (`docs/perf/SCOREBOARD.md`)
  3. Binary budget coverage (`docs/perf/binary_budgets.json`)
  4. Fuzz target & seed inventory (`fuzz/Cargo.toml` + `fuzz/seeds/`)
  5. Handoff ledger count & recent wave milestones (`docs/handoff/ledger/2026-12-02-*.md`)
  6. Core guardrail & recovery test status (optional `--run-tests` flag)
  7. Resource & architecture efficiency summary (optional `docs/perf/EFFICIENCY_REPORT.md`)
  8. Formal verification proofs (`tests/formal_*.rs` + `docs/perf/FORMAL_PROOFS.md`)
  9. Release benchmarks (`tests/bench_*.rs` + optional `docs/perf/BENCHMARKS_W29.md`)
 10. Live-ISO & ELF baselines (`docs/perf/LIVE_ISO_MANIFEST.json` + `docs/perf/elf_baselines_w29.json`)

Outputs both machine-readable JSON (`--json-out`) and a crisp executive
Markdown dashboard (`--markdown-out`, e.g. `docs/perf/RELEASE_READINESS.md`).
"""
from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import time
import tomllib
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Mapping, Optional, Sequence, Tuple

SCRIPT_DIR = Path(__file__).resolve().parent
DEFAULT_ROOT = SCRIPT_DIR.parent
DEFAULT_LEDGER_PREFIX = "2026-12-02-"
KERNEL_WARN_UTILIZATION_PCT = 95.0

CORE_TEST_MODULES: Tuple[str, ...] = (
    "scripts/tests/test_kernel_design_guardrails.py",
    "scripts/tests/test_scoreboard.py",
    "scripts/tests/test_binary_size_budget.py",
    "scripts/tests/test_service_recovery_matrix.py",
)

STATUS_BADGE: Dict[str, str] = {
    "green": "GREEN",
    "warn": "WARN",
    "fail": "FAIL",
    "skipped": "SKIPPED",
}

KERNEL_BUDGET_RE = re.compile(r"^\s*KERNEL_LINE_BUDGET\s*=\s*([0-9_]+)\b", re.MULTILINE)
HEADING_RE = re.compile(r"^#\s+(.+?)\s*$", re.MULTILINE)
BRANCH_META_RE = re.compile(r"^\s*-\s+\*\*Branch\*\*:\s*(.+?)\s*$", re.MULTILINE)
UNITTEST_RAN_RE = re.compile(r"Ran\s+(\d+)\s+tests?\s+in\s+([0-9.]+)s")


def rollup_status(statuses: Sequence[str]) -> str:
    """Roll up section statuses into a single overall status (green/warn/fail).

    Rules:
      - Any 'fail' -> 'fail'
      - Else any 'warn' -> 'warn'
      - Else if at least one 'green' -> 'green'
      - Else -> 'warn'
    """
    normalized = [s.lower() for s in statuses]
    if "fail" in normalized:
        return "fail"
    if "warn" in normalized:
        return "warn"
    if "green" in normalized:
        return "green"
    return "warn"


def _git_metadata(root: Path) -> Dict[str, Optional[str]]:
    meta: Dict[str, Optional[str]] = {"head": None, "branch": None}
    for key, args in (
        ("head", ["git", "rev-parse", "--short", "HEAD"]),
        ("branch", ["git", "rev-parse", "--abbrev-ref", "HEAD"]),
    ):
        try:
            proc = subprocess.run(
                args,
                cwd=root,
                capture_output=True,
                text=True,
                check=True,
                timeout=10,
            )
            val = proc.stdout.strip()
            if val:
                meta[key] = val
        except (OSError, subprocess.SubprocessError):
            pass
    return meta


def parse_kernel_budget_value(guardrails_path: Path) -> Optional[int]:
    """Extract `KERNEL_LINE_BUDGET` integer from test_kernel_design_guardrails.py."""
    if not guardrails_path.is_file():
        return None
    text = guardrails_path.read_text(encoding="utf-8", errors="replace")
    match = KERNEL_BUDGET_RE.search(text)
    if not match:
        return None
    return int(match.group(1).replace("_", ""))


def audit_kernel_lines(
    root: Path,
    warn_utilization_pct: float = KERNEL_WARN_UTILIZATION_PCT,
) -> Dict[str, Any]:
    """Audit non-blank Rust lines in kernel/src against KERNEL_LINE_BUDGET."""
    guardrails_path = root / "scripts/tests/test_kernel_design_guardrails.py"
    kernel_src = root / "kernel/src"
    budget = parse_kernel_budget_value(guardrails_path)

    if budget is None or not kernel_src.is_dir():
        reasons = []
        if budget is None:
            reasons.append("KERNEL_LINE_BUDGET not found in scripts/tests/test_kernel_design_guardrails.py")
        if not kernel_src.is_dir():
            reasons.append("kernel/src directory missing")
        return {
            "status": "fail",
            "non_blank_lines": 0,
            "budget": budget,
            "headroom_lines": None,
            "utilization_pct": None,
            "rust_file_count": 0,
            "summary": "; ".join(reasons),
        }

    rs_files = sorted(p for p in kernel_src.rglob("*.rs") if p.is_file())
    lines = 0
    for path in rs_files:
        lines += sum(1 for line in path.read_text(encoding="utf-8", errors="replace").splitlines() if line.strip())

    headroom = budget - lines
    utilization_pct = round((lines / budget) * 100.0, 2) if budget > 0 else 100.0

    if lines > budget:
        status = "fail"
        summary = f"Over budget by {-headroom:,} lines ({lines:,} / {budget:,}, {utilization_pct:.2f}%)"
    elif utilization_pct >= warn_utilization_pct:
        status = "warn"
        summary = f"Within budget with tight headroom: {lines:,} / {budget:,} lines ({headroom:,} remaining, {utilization_pct:.2f}%)"
    else:
        status = "green"
        summary = f"{lines:,} / {budget:,} lines ({headroom:,} remaining, {utilization_pct:.2f}%)"

    return {
        "status": status,
        "non_blank_lines": lines,
        "budget": budget,
        "headroom_lines": headroom,
        "utilization_pct": utilization_pct,
        "rust_file_count": len(rs_files),
        "summary": summary,
    }


def _parse_markdown_table(section_text: str) -> List[Dict[str, str]]:
    """Parse the first GitHub-flavored Markdown table in a section."""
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


def _extract_section(markdown: str, heading_prefix: str) -> str:
    """Extract content under a `## <heading_prefix>...` section until the next `## `."""
    pattern = re.compile(rf"^##\s+{re.escape(heading_prefix)}[^\n]*\n(.*?)(?=^##\s+|\Z)", re.MULTILINE | re.DOTALL)
    match = pattern.search(markdown)
    return match.group(1) if match else ""


def _strip_md_emphasis(text: str) -> str:
    return text.replace("**", "").replace("*", "").replace("`", "").strip()


def audit_scoreboard(root: Path) -> Dict[str, Any]:
    """Parse docs/perf/SCOREBOARD.md for KVM headline and Desktop UI summaries."""
    scoreboard_path = root / "docs/perf/SCOREBOARD.md"
    if not scoreboard_path.is_file():
        return {
            "status": "fail",
            "scoreboard_exists": False,
            "kvm_headline": {
                "total": 0,
                "measured": 0,
                "pending": 0,
                "tcg_baselines": 0,
                "regressions": 0,
            },
            "desktop_ui": {
                "total": 0,
                "passed": 0,
                "failed": 0,
                "metrics": [],
            },
            "summary": "docs/perf/SCOREBOARD.md missing",
        }

    text = scoreboard_path.read_text(encoding="utf-8", errors="replace")

    headline_section = _extract_section(text, "Headline 8-Metric Scoreboard")
    headline_rows = _parse_markdown_table(headline_section)
    kvm_total = len(headline_rows)
    kvm_pending = 0
    kvm_measured = 0
    kvm_regressions = 0
    tcg_baselines = 0

    for row in headline_rows:
        status_cell = _strip_md_emphasis(row.get("Status", "")).lower()
        sexos_cell = _strip_md_emphasis(row.get("SexOS (KVM Med-of-3)", "")).lower()
        tcg_cell = _strip_md_emphasis(row.get("Verified TCG Baseline", ""))
        if tcg_cell and tcg_cell not in ("—", "-", "N/A"):
            tcg_baselines += 1
        if "pending" in status_cell or "pending" in sexos_cell:
            kvm_pending += 1
        else:
            kvm_measured += 1
            if any(tok in status_cell for tok in ("fail", "regression", "over")):
                kvm_regressions += 1

    desktop_section = _extract_section(text, "Desktop UI & Interactive Responsiveness Metrics")
    desktop_rows = _parse_markdown_table(desktop_section)
    desktop_metrics: List[Dict[str, str]] = []
    desktop_passed = 0
    desktop_failed = 0
    for row in desktop_rows:
        status_val = _strip_md_emphasis(row.get("Status", "")).upper()
        item = {
            "component": _strip_md_emphasis(row.get("Component", "")),
            "metric": _strip_md_emphasis(row.get("Metric", "")),
            "measured": _strip_md_emphasis(row.get("Measured (Wave 1/2)", "")),
            "budget": _strip_md_emphasis(row.get("Budget", "")),
            "status": status_val,
        }
        desktop_metrics.append(item)
        if status_val == "PASS":
            desktop_passed += 1
        else:
            desktop_failed += 1

    desktop_total = len(desktop_metrics)

    if kvm_total == 0 or desktop_total == 0 or desktop_failed > 0 or kvm_regressions > 0:
        status = "fail"
    elif kvm_pending > 0:
        status = "warn"
    else:
        status = "green"

    summary = (
        f"Desktop UI {desktop_passed}/{desktop_total} PASS; "
        f"KVM headline {kvm_measured}/{kvm_total} measured ({kvm_pending} pending, {tcg_baselines} TCG baselines)"
    )

    return {
        "status": status,
        "scoreboard_exists": True,
        "kvm_headline": {
            "total": kvm_total,
            "measured": kvm_measured,
            "pending": kvm_pending,
            "tcg_baselines": tcg_baselines,
            "regressions": kvm_regressions,
        },
        "desktop_ui": {
            "total": desktop_total,
            "passed": desktop_passed,
            "failed": desktop_failed,
            "metrics": desktop_metrics,
        },
        "summary": summary,
    }


def audit_binary_budgets(root: Path) -> Dict[str, Any]:
    """Audit docs/perf/binary_budgets.json coverage and built artifact availability."""
    budget_path = root / "docs/perf/binary_budgets.json"
    if not budget_path.is_file():
        return {
            "status": "fail",
            "schema_version": None,
            "regression_threshold_pct": None,
            "total_binaries": 0,
            "by_category": {},
            "with_baseline_count": 0,
            "with_text_cap_count": 0,
            "built_on_disk_count": 0,
            "summary": "docs/perf/binary_budgets.json missing",
        }

    try:
        data = json.loads(budget_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return {
            "status": "fail",
            "schema_version": None,
            "regression_threshold_pct": None,
            "total_binaries": 0,
            "by_category": {},
            "with_baseline_count": 0,
            "with_text_cap_count": 0,
            "built_on_disk_count": 0,
            "summary": f"Invalid binary_budgets.json: {exc}",
        }

    binaries = data.get("binaries")
    if not isinstance(binaries, dict) or not binaries:
        return {
            "status": "fail",
            "schema_version": data.get("schema_version"),
            "regression_threshold_pct": data.get("default_regression_threshold_pct"),
            "total_binaries": 0,
            "by_category": {},
            "with_baseline_count": 0,
            "with_text_cap_count": 0,
            "built_on_disk_count": 0,
            "summary": "binary_budgets.json defines 0 binaries",
        }

    by_category: Dict[str, int] = {}
    with_baseline = 0
    with_text_cap = 0
    built_on_disk = 0

    for _name, spec in binaries.items():
        if not isinstance(spec, dict):
            continue
        cat = str(spec.get("category", "unknown"))
        by_category[cat] = by_category.get(cat, 0) + 1
        if spec.get("baseline_total_bytes") is not None:
            with_baseline += 1
        if spec.get("max_text_bytes") is not None:
            with_text_cap += 1
        paths = spec.get("paths", [])
        if isinstance(paths, list) and any((root / p).is_file() for p in paths):
            built_on_disk += 1

    total = len(binaries)
    required_categories = ("kernel", "server", "app")
    missing_categories = [c for c in required_categories if by_category.get(c, 0) == 0]

    if missing_categories or with_baseline == 0:
        status = "warn"
    else:
        status = "green"

    cat_summary = ", ".join(f"{k}={v}" for k, v in sorted(by_category.items()))
    summary = (
        f"{total} binaries budgeted ({cat_summary}); "
        f"{with_baseline} with recorded baseline, {built_on_disk} built locally"
    )
    if missing_categories:
        summary += f"; missing categories: {', '.join(missing_categories)}"

    return {
        "status": status,
        "schema_version": data.get("schema_version"),
        "regression_threshold_pct": data.get("default_regression_threshold_pct"),
        "total_binaries": total,
        "by_category": dict(sorted(by_category.items())),
        "with_baseline_count": with_baseline,
        "with_text_cap_count": with_text_cap,
        "built_on_disk_count": built_on_disk,
        "missing_categories": missing_categories,
        "summary": summary,
    }


def audit_fuzz_inventory(root: Path) -> Dict[str, Any]:
    """Audit fuzz/Cargo.toml [[bin]] targets and fuzz/seeds/ coverage."""
    cargo_path = root / "fuzz/Cargo.toml"
    seeds_root = root / "fuzz/seeds"

    if not cargo_path.is_file():
        return {
            "status": "fail",
            "target_count": 0,
            "seeded_target_count": 0,
            "total_seed_files": 0,
            "total_seed_bytes": 0,
            "unseeded_targets": [],
            "missing_source_targets": [],
            "orphan_seed_dirs": [],
            "summary": "fuzz/Cargo.toml missing",
        }

    try:
        manifest = tomllib.loads(cargo_path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as exc:
        return {
            "status": "fail",
            "target_count": 0,
            "seeded_target_count": 0,
            "total_seed_files": 0,
            "total_seed_bytes": 0,
            "unseeded_targets": [],
            "missing_source_targets": [],
            "orphan_seed_dirs": [],
            "summary": f"Invalid fuzz/Cargo.toml: {exc}",
        }

    bins = manifest.get("bin", [])
    if not isinstance(bins, list) or not bins:
        return {
            "status": "fail",
            "target_count": 0,
            "seeded_target_count": 0,
            "total_seed_files": 0,
            "total_seed_bytes": 0,
            "unseeded_targets": [],
            "missing_source_targets": [],
            "orphan_seed_dirs": [],
            "summary": "No [[bin]] fuzz targets declared in fuzz/Cargo.toml",
        }

    target_names: List[str] = []
    missing_sources: List[str] = []
    unseeded_targets: List[str] = []
    seeded_count = 0
    total_seed_files = 0
    total_seed_bytes = 0

    for entry in bins:
        name = str(entry.get("name", "")).strip()
        rel_path = str(entry.get("path", "")).strip()
        if not name:
            continue
        target_names.append(name)
        src_path = (root / "fuzz" / rel_path) if rel_path else (root / "fuzz/fuzz_targets" / f"{name}.rs")
        if not src_path.is_file():
            missing_sources.append(name)

        seed_dir = seeds_root / name
        seed_files = [p for p in seed_dir.rglob("*") if p.is_file()] if seed_dir.is_dir() else []
        if seed_files:
            seeded_count += 1
            total_seed_files += len(seed_files)
            total_seed_bytes += sum(p.stat().st_size for p in seed_files)
        else:
            unseeded_targets.append(name)

    target_set = set(target_names)
    orphan_seed_dirs: List[str] = []
    if seeds_root.is_dir():
        for child in sorted(seeds_root.iterdir()):
            if child.is_dir() and child.name not in target_set:
                orphan_seed_dirs.append(child.name)

    target_count = len(target_names)
    if missing_sources or target_count == 0:
        status = "fail"
    elif unseeded_targets:
        status = "warn"
    else:
        status = "green"

    summary = (
        f"{target_count} fuzz targets, {seeded_count}/{target_count} seeded "
        f"({total_seed_files} seed files, {total_seed_bytes:,} B)"
    )
    if missing_sources:
        summary += f"; missing source: {', '.join(missing_sources)}"
    elif unseeded_targets:
        summary += f"; unseeded: {', '.join(unseeded_targets[:5])}"

    return {
        "status": status,
        "target_count": target_count,
        "seeded_target_count": seeded_count,
        "total_seed_files": total_seed_files,
        "total_seed_bytes": total_seed_bytes,
        "unseeded_targets": sorted(unseeded_targets),
        "missing_source_targets": sorted(missing_sources),
        "orphan_seed_dirs": orphan_seed_dirs,
        "summary": summary,
    }


def _classify_ledger_wave(filename: str) -> str:
    stem = Path(filename).stem
    wave_match = re.search(r"-(?:w|wave)(\d+)(?:[-_]|$)", stem, re.IGNORECASE)
    if wave_match:
        wave_num = int(wave_match.group(1))
        if wave_num >= 1:
            return f"wave{wave_num}"
    if re.search(r"-l\d+(?:[-_]|$)", stem, re.IGNORECASE):
        return "wave1"
    return "other"


def _wave_sort_key(wave_label: str) -> Tuple[int, int, str]:
    match = re.fullmatch(r"wave(\d+)", wave_label)
    if match:
        return (0, int(match.group(1)), wave_label)
    return (1, 0, wave_label)


def audit_handoff_ledger(
    root: Path,
    ledger_prefix: str = DEFAULT_LEDGER_PREFIX,
) -> Dict[str, Any]:
    """Audit docs/handoff/ledger/ entries and recent wave milestones."""
    ledger_dir = root / "docs/handoff/ledger"
    if not ledger_dir.is_dir():
        return {
            "status": "fail",
            "total_ledger_files": 0,
            "recent_prefix": ledger_prefix,
            "recent_count": 0,
            "waves": {},
            "milestones": [],
            "summary": "docs/handoff/ledger directory missing",
        }

    all_md = sorted(p for p in ledger_dir.glob("*.md") if p.is_file())
    recent_md = sorted(p for p in all_md if p.name.startswith(ledger_prefix))

    waves: Dict[str, int] = {}
    milestones: List[Dict[str, Optional[str]]] = []

    for path in recent_md:
        text = path.read_text(encoding="utf-8", errors="replace")
        title_match = HEADING_RE.search(text)
        branch_match = BRANCH_META_RE.search(text)
        wave = _classify_ledger_wave(path.name)
        waves[wave] = waves.get(wave, 0) + 1
        milestones.append(
            {
                "file": path.name,
                "wave": wave,
                "title": title_match.group(1).strip() if title_match else path.stem,
                "branch": branch_match.group(1).strip() if branch_match else None,
            }
        )

    sorted_waves = dict(sorted(waves.items(), key=lambda kv: _wave_sort_key(kv[0])))

    if not all_md:
        status = "fail"
        summary = "0 ledger files found in docs/handoff/ledger"
    elif not recent_md:
        status = "warn"
        summary = f"{len(all_md)} total ledger files, 0 matching prefix '{ledger_prefix}'"
    else:
        status = "green"
        wave_parts = ", ".join(f"{k}={v}" for k, v in sorted_waves.items())
        summary = f"{len(recent_md)} recent wave ledgers ({wave_parts}); {len(all_md)} total in ledger"

    return {
        "status": status,
        "total_ledger_files": len(all_md),
        "recent_prefix": ledger_prefix,
        "recent_count": len(recent_md),
        "waves": sorted_waves,
        "milestones": milestones,
        "summary": summary,
    }


def audit_core_tests(
    root: Path,
    run_tests: bool = False,
    test_modules: Sequence[str] = CORE_TEST_MODULES,
    timeout_s: int = 120,
) -> Dict[str, Any]:
    """Check presence and optionally execute core guardrail & recovery tests."""
    results: List[Dict[str, Any]] = []
    missing: List[str] = []

    for mod in test_modules:
        mod_path = root / mod
        exists = mod_path.is_file()
        if not exists:
            missing.append(mod)
        if not run_tests:
            results.append(
                {
                    "module": mod,
                    "exists": exists,
                    "status": "skipped" if exists else "fail",
                    "tests_run": None,
                    "duration_s": None,
                    "error": None if exists else "test file missing",
                }
            )
            continue

        if not exists:
            results.append(
                {
                    "module": mod,
                    "exists": False,
                    "status": "fail",
                    "tests_run": 0,
                    "duration_s": 0.0,
                    "error": "test file missing",
                }
            )
            continue

        t0 = time.monotonic()
        try:
            proc = subprocess.run(
                [sys.executable, "-m", "unittest", mod],
                cwd=root,
                capture_output=True,
                text=True,
                timeout=timeout_s,
            )
            elapsed = round(time.monotonic() - t0, 3)
            combined = (proc.stdout or "") + "\n" + (proc.stderr or "")
            ran_match = UNITTEST_RAN_RE.search(combined)
            tests_run = int(ran_match.group(1)) if ran_match else None
            passed = proc.returncode == 0
            err_tail = None
            if not passed:
                tail_lines = [ln for ln in combined.strip().splitlines() if ln.strip()][-6:]
                err_tail = " | ".join(tail_lines)
            results.append(
                {
                    "module": mod,
                    "exists": True,
                    "status": "green" if passed else "fail",
                    "tests_run": tests_run,
                    "duration_s": elapsed,
                    "error": err_tail,
                }
            )
        except subprocess.TimeoutExpired:
            elapsed = round(time.monotonic() - t0, 3)
            results.append(
                {
                    "module": mod,
                    "exists": True,
                    "status": "fail",
                    "tests_run": None,
                    "duration_s": elapsed,
                    "error": f"timed out after {timeout_s}s",
                }
            )

    if not run_tests:
        status = "fail" if missing else "skipped"
        summary = (
            f"Not executed (pass --run-tests to execute {len(test_modules)} core suites)"
            if not missing
            else f"Missing core test modules: {', '.join(missing)}"
        )
        return {
            "status": status,
            "executed": False,
            "suites_total": len(test_modules),
            "suites_passed": 0,
            "suites_failed": len(missing),
            "total_tests_run": 0,
            "results": results,
            "summary": summary,
        }

    suites_passed = sum(1 for r in results if r["status"] == "green")
    suites_failed = sum(1 for r in results if r["status"] != "green")
    total_tests_run = sum(r["tests_run"] or 0 for r in results)
    status = "green" if suites_failed == 0 else "fail"
    summary = f"{suites_passed}/{len(results)} suites passed ({total_tests_run} tests executed)"

    return {
        "status": status,
        "executed": True,
        "suites_total": len(results),
        "suites_passed": suites_passed,
        "suites_failed": suites_failed,
        "total_tests_run": total_tests_run,
        "results": results,
        "summary": summary,
    }


def audit_efficiency(root: Path) -> Dict[str, Any]:
    """Parse optional docs/perf/EFFICIENCY_REPORT.md if present."""
    report_path = root / "docs/perf/EFFICIENCY_REPORT.md"
    if not report_path.is_file():
        return {
            "status": "skipped",
            "report_exists": False,
            "report_status": None,
            "generated_info": None,
            "pillars": [],
            "monolith_count": None,
            "watchlist_count": None,
            "static_sex_font_apps": None,
            "shared_font_pool_savings": None,
            "summary": "docs/perf/EFFICIENCY_REPORT.md not present (optional)",
        }

    text = report_path.read_text(encoding="utf-8", errors="replace")

    status_match = re.search(r"Overall Status:\*{0,2}\s*\*\*([A-Z]+)\*\*", text)
    report_status = status_match.group(1).lower() if status_match else None

    gen_match = re.search(r"Git / Generated:\*\*\s*([^\n]+)", text)
    generated_info = gen_match.group(1).strip() if gen_match else None

    exec_section = _extract_section(text, "Executive Summary")
    exec_rows = _parse_markdown_table(exec_section)
    pillars: List[Dict[str, str]] = []
    for row in exec_rows:
        pillar_name = _strip_md_emphasis(row.get("Audit Pillar", ""))
        pillar_status = _strip_md_emphasis(row.get("Status", "")).lower()
        finding = _strip_md_emphasis(row.get("Headline Finding", ""))
        if pillar_name:
            pillars.append(
                {
                    "pillar": pillar_name,
                    "status": pillar_status or "warn",
                    "finding": finding,
                }
            )

    if report_status in ("green", "warn", "fail"):
        status = report_status
    elif pillars:
        status = rollup_status([p["status"] for p in pillars])
    else:
        status = "warn"

    monolith_match = re.search(r"(\d+)\s+monoliths?\s*>", text)
    watchlist_match = re.search(r"(\d+)\s+watchlist\s+file", text)
    monolith_count = int(monolith_match.group(1)) if monolith_match else None
    watchlist_count = int(watchlist_match.group(1)) if watchlist_match else None

    font_apps_match = re.search(
        r"Apps Linking Static `sex-font` Crate:\*\*\s*`(\d+)`|(\d+)\s+app\(s\)\s+linking\s+static\s+sex-font",
        text,
    )
    static_sex_font_apps: Optional[int] = None
    if font_apps_match:
        raw_apps = font_apps_match.group(1) or font_apps_match.group(2)
        if raw_apps is not None:
            static_sex_font_apps = int(raw_apps)

    savings_match = re.search(
        r"Estimated `SharedFontPool` Deduplication Opportunity:\*\*\s*\*\*([^*]+)\*\*",
        text,
    )
    if savings_match:
        shared_font_pool_savings: Optional[str] = savings_match.group(1).strip()
    else:
        fallback_savings = re.search(r"(~?[0-9.]+ [KMGT]iB)\s+SharedFontPool", text)
        shared_font_pool_savings = fallback_savings.group(1).strip() if fallback_savings else None

    if pillars:
        pillar_counts: List[str] = []
        for label in ("green", "warn", "fail"):
            cnt = sum(1 for p in pillars if p["status"] == label)
            if cnt:
                pillar_counts.append(f"{cnt} {label.upper()}")
        summary_parts = [f"{len(pillars)} pillars ({', '.join(pillar_counts) or status.upper()})"]
        if monolith_count is not None and watchlist_count is not None:
            summary_parts.append(f"{monolith_count} monoliths, {watchlist_count} watchlist")
        if shared_font_pool_savings:
            summary_parts.append(f"{shared_font_pool_savings} SharedFontPool opportunity")
        summary = "; ".join(summary_parts)
    else:
        summary = f"EFFICIENCY_REPORT.md present (status={status.upper()})"

    return {
        "status": status,
        "report_exists": True,
        "report_status": report_status,
        "generated_info": generated_info,
        "pillars": pillars,
        "monolith_count": monolith_count,
        "watchlist_count": watchlist_count,
        "static_sex_font_apps": static_sex_font_apps,
        "shared_font_pool_savings": shared_font_pool_savings,
        "summary": summary,
    }


def _safe_int(value: str) -> Optional[int]:
    cleaned = _strip_md_emphasis(value).replace(",", "").strip()
    if cleaned.isdigit():
        return int(cleaned)
    return None


def audit_formal_proofs(root: Path) -> Dict[str, Any]:
    """Scan tests/formal_*.rs and parse docs/perf/FORMAL_PROOFS.md if present."""
    tests_dir = root / "tests"
    suite_files = (
        sorted(p.relative_to(root).as_posix() for p in tests_dir.glob("formal_*.rs") if p.is_file())
        if tests_dir.is_dir()
        else []
    )
    suite_file_count = len(suite_files)
    report_path = root / "docs/perf/FORMAL_PROOFS.md"
    report_exists = report_path.is_file()

    if not report_exists:
        if suite_file_count == 0:
            return {
                "status": "skipped",
                "report_exists": False,
                "report_gate": None,
                "generated_at": None,
                "suite_file_count": 0,
                "suite_files": [],
                "suites_total": 0,
                "suites_passed": 0,
                "suites_failed": 0,
                "proofs_passed": None,
                "proofs_failed": None,
                "proofs_ignored": None,
                "suites": [],
                "summary": "No formal proof suites or docs/perf/FORMAL_PROOFS.md present (optional)",
            }
        return {
            "status": "warn",
            "report_exists": False,
            "report_gate": "pending",
            "generated_at": None,
            "suite_file_count": suite_file_count,
            "suite_files": suite_files,
            "suites_total": suite_file_count,
            "suites_passed": 0,
            "suites_failed": 0,
            "proofs_passed": None,
            "proofs_failed": None,
            "proofs_ignored": None,
            "suites": [],
            "summary": (
                f"{suite_file_count} formal suite(s) under tests/formal_*.rs; "
                "docs/perf/FORMAL_PROOFS.md pending"
            ),
        }

    text = report_path.read_text(encoding="utf-8", errors="replace")

    gate_match = re.search(r"Overall\s+(?:Gate|Status):\*{0,2}\s*\*\*([A-Z]+)\*\*", text)
    report_gate = gate_match.group(1).lower() if gate_match else None

    gen_match = re.search(r"Generated:\*{0,2}\s*`?([^`\n]+)`?", text)
    generated_at = gen_match.group(1).strip() if gen_match else None

    suites_section = _extract_section(text, "Suite Results")
    suite_rows = _parse_markdown_table(suites_section)
    suites: List[Dict[str, Any]] = []
    for row in suite_rows:
        suite_name = _strip_md_emphasis(row.get("Suite", ""))
        if not suite_name:
            continue
        suites.append(
            {
                "suite": suite_name,
                "runner": _strip_md_emphasis(row.get("Runner", "")),
                "source": _strip_md_emphasis(row.get("Source", "")),
                "status": _strip_md_emphasis(row.get("Status", "")).upper(),
                "passed": _safe_int(row.get("Passed", "")),
                "failed": _safe_int(row.get("Failed", "")),
                "ignored": _safe_int(row.get("Ignored", "")),
                "duration_s": _strip_md_emphasis(row.get("Duration (s)", "")),
            }
        )

    suites_line = re.search(
        r"Suites:\*{0,2}\s*`?(\d+)`?\s*/\s*`?(\d+)`?\s*passed(?:\s*\(`?(\d+)`?\s*failed\))?",
        text,
    )
    if suites_line:
        suites_passed = int(suites_line.group(1))
        suites_total = int(suites_line.group(2))
        suites_failed = int(suites_line.group(3)) if suites_line.group(3) is not None else max(0, suites_total - suites_passed)
    elif suites:
        suites_total = len(suites)
        suites_passed = sum(1 for s in suites if s["status"] == "PASS")
        suites_failed = sum(1 for s in suites if s["status"] != "PASS")
    else:
        suites_total = suite_file_count
        suites_passed = 0
        suites_failed = 0

    proofs_line = re.search(
        r"Proofs:\*{0,2}\s*`?(\d+)`?\s*passed,\s*`?(\d+)`?\s*failed,\s*`?(\d+)`?\s*ignored",
        text,
    )
    if proofs_line:
        proofs_passed: Optional[int] = int(proofs_line.group(1))
        proofs_failed: Optional[int] = int(proofs_line.group(2))
        proofs_ignored: Optional[int] = int(proofs_line.group(3))
    elif suites and all(s["passed"] is not None for s in suites):
        proofs_passed = sum(s["passed"] or 0 for s in suites)
        proofs_failed = sum(s["failed"] or 0 for s in suites)
        proofs_ignored = sum(s["ignored"] or 0 for s in suites)
    else:
        proofs_passed = None
        proofs_failed = None
        proofs_ignored = None

    if report_gate == "fail" or suites_failed > 0 or (proofs_failed is not None and proofs_failed > 0):
        status = "fail"
    elif report_gate == "warn":
        status = "warn"
    elif report_gate in ("pass", "green") or (suites_total > 0 and suites_failed == 0):
        status = "green"
    else:
        status = "warn"

    summary_parts = [f"{suites_passed}/{suites_total} proof suites PASS" if suites_failed == 0 else f"{suites_passed}/{suites_total} proof suites passed ({suites_failed} failed)"]
    if proofs_passed is not None:
        summary_parts.append(f"{proofs_passed} proofs passed, {proofs_failed or 0} failed")
    summary_parts.append(f"{suite_file_count} top-level tests/formal_*.rs suites")
    summary = "; ".join(summary_parts)

    return {
        "status": status,
        "report_exists": True,
        "report_gate": report_gate,
        "generated_at": generated_at,
        "suite_file_count": suite_file_count,
        "suite_files": suite_files,
        "suites_total": suites_total,
        "suites_passed": suites_passed,
        "suites_failed": suites_failed,
        "proofs_passed": proofs_passed,
        "proofs_failed": proofs_failed,
        "proofs_ignored": proofs_ignored,
        "suites": suites,
        "summary": summary,
    }


def audit_release_benchmarks(root: Path) -> Dict[str, Any]:
    """Scan tests/bench_*.rs and parse optional docs/perf/BENCHMARKS_W29.md."""
    tests_dir = root / "tests"
    suite_files = (
        sorted(p.relative_to(root).as_posix() for p in tests_dir.glob("bench_*.rs") if p.is_file())
        if tests_dir.is_dir()
        else []
    )
    suite_count = len(suite_files)
    report_path = root / "docs/perf/BENCHMARKS_W29.md"
    report_exists = report_path.is_file()

    if not report_exists:
        if suite_count == 0:
            return {
                "status": "skipped",
                "report_exists": False,
                "report_status": "pending",
                "suite_count": 0,
                "suite_files": [],
                "measured_count": 0,
                "failed_count": 0,
                "benchmarks": [],
                "summary": "No benchmark suites or docs/perf/BENCHMARKS_W29.md present (optional)",
            }
        return {
            "status": "green",
            "report_exists": False,
            "report_status": "pending",
            "suite_count": suite_count,
            "suite_files": suite_files,
            "measured_count": 0,
            "failed_count": 0,
            "benchmarks": [],
            "summary": (
                f"{suite_count} benchmark suite(s) under tests/bench_*.rs "
                "(docs/perf/BENCHMARKS_W29.md pending)"
            ),
        }

    text = report_path.read_text(encoding="utf-8", errors="replace")
    status_match = re.search(r"Overall\s+(?:Status|Gate):\*{0,2}\s*\*\*([A-Z]+)\*\*", text)
    report_status = status_match.group(1).lower() if status_match else "present"

    rows = _parse_markdown_table(text)
    benchmarks: List[Dict[str, str]] = []
    failed_count = 0
    for row in rows:
        name = _strip_md_emphasis(
            row.get("Benchmark") or row.get("Suite") or row.get("Metric") or next(iter(row.values()), "")
        )
        row_status = _strip_md_emphasis(row.get("Status", "")).upper()
        result_val = _strip_md_emphasis(
            row.get("Result") or row.get("Measured") or row.get("Throughput") or row.get("Latency") or ""
        )
        if not name:
            continue
        benchmarks.append({"name": name, "result": result_val, "status": row_status or "PRESENT"})
        if any(tok in row_status.lower() for tok in ("fail", "regression", "over")):
            failed_count += 1

    if report_status == "fail" or failed_count > 0:
        status = "fail"
    elif report_status == "warn":
        status = "warn"
    else:
        status = "green"

    summary = f"BENCHMARKS_W29.md present ({len(benchmarks)} benchmark row(s), {failed_count} failed); {suite_count} tests/bench_*.rs suite(s)"

    return {
        "status": status,
        "report_exists": True,
        "report_status": report_status,
        "suite_count": suite_count,
        "suite_files": suite_files,
        "measured_count": len(benchmarks),
        "failed_count": failed_count,
        "benchmarks": benchmarks,
        "summary": summary,
    }


def _inspect_json_artifact(path: Path) -> Dict[str, Any]:
    if not path.is_file():
        return {
            "state": "pending",
            "exists": False,
            "valid_json": None,
            "size_bytes": 0,
            "entry_count": None,
            "schema_version": None,
            "error": None,
        }
    size_bytes = path.stat().st_size
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return {
            "state": "invalid",
            "exists": True,
            "valid_json": False,
            "size_bytes": size_bytes,
            "entry_count": None,
            "schema_version": None,
            "error": str(exc),
        }

    entry_count: Optional[int] = None
    schema_version: Any = None
    if isinstance(data, dict):
        schema_version = data.get("schema_version")
        for key in ("binaries", "artifacts", "entries", "files", "elfs"):
            val = data.get(key)
            if isinstance(val, (dict, list)):
                entry_count = len(val)
                break
        if entry_count is None:
            entry_count = len(data)
    elif isinstance(data, list):
        entry_count = len(data)

    return {
        "state": "present",
        "exists": True,
        "valid_json": True,
        "size_bytes": size_bytes,
        "entry_count": entry_count,
        "schema_version": schema_version,
        "error": None,
    }


def audit_rc_artifacts(root: Path) -> Dict[str, Any]:
    """Check docs/perf/LIVE_ISO_MANIFEST.json and docs/perf/elf_baselines_w29.json."""
    iso_rel = "docs/perf/LIVE_ISO_MANIFEST.json"
    elf_rel = "docs/perf/elf_baselines_w29.json"

    iso_info = _inspect_json_artifact(root / iso_rel)
    elf_info = _inspect_json_artifact(root / elf_rel)
    iso_info["path"] = iso_rel
    elf_info["path"] = elf_rel

    states = [iso_info["state"], elf_info["state"]]
    present_count = sum(1 for st in states if st == "present")
    pending_count = sum(1 for st in states if st == "pending")
    invalid_count = sum(1 for st in states if st == "invalid")

    if invalid_count > 0:
        status = "fail"
    elif present_count == 2:
        status = "green"
    elif present_count > 0:
        status = "warn"
    else:
        status = "skipped"

    summary = (
        f"LIVE_ISO_MANIFEST.json: {iso_info['state']}; "
        f"elf_baselines_w29.json: {elf_info['state']} "
        f"({present_count}/2 present)"
    )

    return {
        "status": status,
        "present_count": present_count,
        "pending_count": pending_count,
        "invalid_count": invalid_count,
        "live_iso_manifest": iso_info,
        "elf_baselines": elf_info,
        "summary": summary,
    }


def collect_readiness_report(
    root: Path,
    run_tests: bool = False,
    ledger_prefix: str = DEFAULT_LEDGER_PREFIX,
    test_modules: Sequence[str] = CORE_TEST_MODULES,
) -> Dict[str, Any]:
    """Run all 10 readiness audits and assemble the unified report payload."""
    root = root.resolve()
    git_meta = _git_metadata(root)

    kernel = audit_kernel_lines(root)
    scoreboard = audit_scoreboard(root)
    binary_budgets = audit_binary_budgets(root)
    fuzz = audit_fuzz_inventory(root)
    ledger = audit_handoff_ledger(root, ledger_prefix=ledger_prefix)
    tests = audit_core_tests(root, run_tests=run_tests, test_modules=test_modules)
    efficiency = audit_efficiency(root)
    formal_proofs = audit_formal_proofs(root)
    release_benchmarks = audit_release_benchmarks(root)
    rc_artifacts = audit_rc_artifacts(root)

    sections = {
        "kernel_line_budget": kernel,
        "scoreboard": scoreboard,
        "binary_budgets": binary_budgets,
        "fuzz_inventory": fuzz,
        "handoff_ledger": ledger,
        "core_tests": tests,
        "efficiency": efficiency,
        "formal_proofs": formal_proofs,
        "release_benchmarks": release_benchmarks,
        "rc_artifacts": rc_artifacts,
    }

    overall = rollup_status([sec["status"] for sec in sections.values()])
    counts = {
        "green": sum(1 for s in sections.values() if s["status"] == "green"),
        "warn": sum(1 for s in sections.values() if s["status"] == "warn"),
        "fail": sum(1 for s in sections.values() if s["status"] == "fail"),
        "skipped": sum(1 for s in sections.values() if s["status"] == "skipped"),
    }

    return {
        "schema_version": 1,
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "repo_root": str(root),
        "git_head": git_meta["head"],
        "git_branch": git_meta["branch"],
        "overall_status": overall,
        "status_counts": counts,
        "sections": sections,
    }


def _badge(status: str) -> str:
    return STATUS_BADGE.get(status.lower(), status.upper())


def render_markdown(report: Mapping[str, Any]) -> str:
    """Render the unified release readiness report as executive Markdown."""
    sections = report["sections"]
    kernel = sections["kernel_line_budget"]
    scoreboard = sections["scoreboard"]
    budgets = sections["binary_budgets"]
    fuzz = sections["fuzz_inventory"]
    ledger = sections["handoff_ledger"]
    tests = sections["core_tests"]
    efficiency = sections.get("efficiency")
    formal_proofs = sections.get("formal_proofs")
    release_benchmarks = sections.get("release_benchmarks")
    rc_artifacts = sections.get("rc_artifacts")
    counts = report["status_counts"]

    overall = _badge(report["overall_status"])
    branch = report.get("git_branch") or "unknown"
    head = report.get("git_head") or "unknown"

    lines: List[str] = [
        "# SexOS Unified Release Readiness Dashboard",
        "",
        "> **Machine-generated by [`scripts/wave_readiness_audit.py`](../../scripts/wave_readiness_audit.py).**",
        f"> Snapshot from branch `{branch}` @ `{head}` (generated `{report['generated_at']}`).",
        "",
        f"## Executive Summary — Overall Status: **{overall}**",
        "",
        f"- **Gate Rollup:** `{counts['green']}` GREEN, `{counts['warn']}` WARN, `{counts['fail']}` FAIL, `{counts['skipped']}` SKIPPED",
        "",
        "| Area | Status | Key Metric / Summary |",
        "| :--- | :---: | :--- |",
        f"| 1. Kernel Line Budget | **{_badge(kernel['status'])}** | {kernel['summary']} |",
        f"| 2. Desktop UI & KVM Scoreboard | **{_badge(scoreboard['status'])}** | {scoreboard['summary']} |",
        f"| 3. Binary Size Budget Coverage | **{_badge(budgets['status'])}** | {budgets['summary']} |",
        f"| 4. Fuzz Targets & Seed Corpus | **{_badge(fuzz['status'])}** | {fuzz['summary']} |",
        f"| 5. Handoff Ledger & Wave Milestones | **{_badge(ledger['status'])}** | {ledger['summary']} |",
        f"| 6. Core Guardrail & Recovery Tests | **{_badge(tests['status'])}** | {tests['summary']} |",
    ]
    if efficiency is not None:
        lines.append(
            f"| 7. Resource & Architecture Efficiency | **{_badge(efficiency['status'])}** | {efficiency['summary']} |"
        )
    if formal_proofs is not None:
        lines.append(
            f"| 8. Formal Verification Proofs | **{_badge(formal_proofs['status'])}** | {formal_proofs['summary']} |"
        )
    if release_benchmarks is not None:
        lines.append(
            f"| 9. Release Benchmarks | **{_badge(release_benchmarks['status'])}** | {release_benchmarks['summary']} |"
        )
    if rc_artifacts is not None:
        lines.append(
            f"| 10. Live-ISO & ELF Baselines | **{_badge(rc_artifacts['status'])}** | {rc_artifacts['summary']} |"
        )
    lines.extend([
        "",
        "---",
        "",
        "## 1. Kernel Line Budget (`kernel/src`)",
        "",
        f"- **Status:** **{_badge(kernel['status'])}**",
        f"- **Non-blank Rust lines:** `{kernel['non_blank_lines']:,}` / `{kernel['budget']:,}` (`{kernel['utilization_pct']:.2f}%` utilized, `{kernel['headroom_lines']:,}` lines headroom)"
        if kernel.get("budget") is not None
        else f"- **Details:** {kernel['summary']}",
        f"- **Source files scanned:** `{kernel['rust_file_count']}` `.rs` files under `kernel/src/`",
        "- **Source of truth:** [`scripts/tests/test_kernel_design_guardrails.py`](../../scripts/tests/test_kernel_design_guardrails.py)",
        "",
        "---",
        "",
        "## 2. Desktop UI & OS-vs-Linux Scoreboard",
        "",
        f"- **Status:** **{_badge(scoreboard['status'])}**",
        f"- **KVM Headline Coverage:** `{scoreboard['kvm_headline']['measured']}/{scoreboard['kvm_headline']['total']}` measured (`{scoreboard['kvm_headline']['pending']}` pending KVM run, `{scoreboard['kvm_headline']['tcg_baselines']}` verified TCG baselines)",
        f"- **Desktop UI Budgets:** `{scoreboard['desktop_ui']['passed']}/{scoreboard['desktop_ui']['total']}` PASS",
        "- **Full report:** [`docs/perf/SCOREBOARD.md`](./SCOREBOARD.md)",
        "",
    ])

    if scoreboard["desktop_ui"]["metrics"]:
        lines.extend(
            [
                "| Component | Metric | Measured | Budget | Status |",
                "| :--- | :--- | :---: | :---: | :---: |",
            ]
        )
        for m in scoreboard["desktop_ui"]["metrics"]:
            lines.append(
                f"| `{m['component']}` | {m['metric']} | {m['measured']} | {m['budget']} | **{m['status']}** |"
            )
        lines.append("")

    lines.extend(
        [
            "---",
            "",
            "## 3. Binary Size Budget Coverage",
            "",
            f"- **Status:** **{_badge(budgets['status'])}**",
            f"- **Config:** [`docs/perf/binary_budgets.json`](./binary_budgets.json) (schema v`{budgets['schema_version']}`, regression threshold `+{budgets['regression_threshold_pct']}%`)",
            f"- **Total budgeted binaries:** `{budgets['total_binaries']}` (`{budgets['with_baseline_count']}` with recorded baseline, `{budgets['with_text_cap_count']}` with explicit `.text` cap, `{budgets['built_on_disk_count']}` built in local `target/`)",
            "",
        ]
    )

    if budgets["by_category"]:
        lines.extend(
            [
                "| Category | Budgeted Binaries |",
                "| :--- | :---: |",
            ]
        )
        for cat, count in budgets["by_category"].items():
            lines.append(f"| `{cat}` | {count} |")
        lines.append("")

    lines.extend(
        [
            "---",
            "",
            "## 4. Fuzz Target & Seed Corpus Inventory",
            "",
            f"- **Status:** **{_badge(fuzz['status'])}**",
            f"- **Targets declared (`fuzz/Cargo.toml`):** `{fuzz['target_count']}`",
            f"- **Seeded targets (`fuzz/seeds/`):** `{fuzz['seeded_target_count']}/{fuzz['target_count']}` (`{fuzz['total_seed_files']}` seed files, `{fuzz['total_seed_bytes']:,}` bytes total)",
            f"- **Unseeded targets:** `{len(fuzz['unseeded_targets'])}`",
            f"- **Missing target sources:** `{len(fuzz['missing_source_targets'])}`",
            f"- **Orphan seed directories:** `{len(fuzz['orphan_seed_dirs'])}`",
            "",
            "---",
            "",
            "## 5. Handoff Ledger & Recent Wave Milestones",
            "",
            f"- **Status:** **{_badge(ledger['status'])}**",
            f"- **Recent entries (`{ledger['recent_prefix']}*.md`):** `{ledger['recent_count']}` (out of `{ledger['total_ledger_files']}` total ledger files)",
        ]
    )

    if ledger["waves"]:
        wave_str = ", ".join(f"`{k}`: {v}" for k, v in ledger["waves"].items())
        lines.append(f"- **Wave breakdown:** {wave_str}")
    lines.append("")

    if ledger["milestones"]:
        lines.extend(
            [
                "| Wave | Ledger File | Milestone |",
                "| :---: | :--- | :--- |",
            ]
        )
        for ms in ledger["milestones"]:
            lines.append(f"| `{ms['wave']}` | [`{ms['file']}`](../handoff/ledger/{ms['file']}) | {ms['title']} |")
        lines.append("")

    lines.extend(
        [
            "---",
            "",
            "## 6. Core Guardrail & Recovery Tests",
            "",
            f"- **Status:** **{_badge(tests['status'])}** (`executed={str(tests['executed']).lower()}`)",
            f"- **Summary:** {tests['summary']}",
            "",
            "| Test Suite | Exists | Status | Tests Run | Duration |",
            "| :--- | :---: | :---: | :---: | :---: |",
        ]
    )
    for res in tests["results"]:
        exists_str = "yes" if res["exists"] else "no"
        ran_str = str(res["tests_run"]) if res["tests_run"] is not None else "—"
        dur_str = f"{res['duration_s']:.3f}s" if res["duration_s"] is not None else "—"
        lines.append(f"| `{res['module']}` | {exists_str} | **{_badge(res['status'])}** | {ran_str} | {dur_str} |")

    if efficiency is not None:
        lines.extend(
            [
                "",
                "---",
                "",
                "## 7. Resource & Architecture Efficiency",
                "",
                f"- **Status:** **{_badge(efficiency['status'])}**",
                f"- **Summary:** {efficiency['summary']}",
            ]
        )
        if efficiency.get("report_exists"):
            lines.append("- **Full report:** [`docs/perf/EFFICIENCY_REPORT.md`](./EFFICIENCY_REPORT.md)")
            if efficiency.get("generated_info"):
                lines.append(f"- **Snapshot:** {efficiency['generated_info']}")
            if efficiency.get("pillars"):
                lines.extend(
                    [
                        "",
                        "| Audit Pillar | Status | Headline Finding |",
                        "| :--- | :---: | :--- |",
                    ]
                )
                for p in efficiency["pillars"]:
                    lines.append(f"| {p['pillar']} | **{_badge(p['status'])}** | {p['finding']} |")
        else:
            lines.append("- **Report:** `docs/perf/EFFICIENCY_REPORT.md` not present (optional)")

    if formal_proofs is not None:
        lines.extend(
            [
                "",
                "---",
                "",
                "## 8. Formal Verification Proofs",
                "",
                f"- **Status:** **{_badge(formal_proofs['status'])}**",
                f"- **Summary:** {formal_proofs['summary']}",
                f"- **Top-level suites (`tests/formal_*.rs`):** `{formal_proofs['suite_file_count']}`",
            ]
        )
        if formal_proofs.get("report_exists"):
            lines.append("- **Full report:** [`docs/perf/FORMAL_PROOFS.md`](./FORMAL_PROOFS.md)")
            if formal_proofs.get("generated_at"):
                lines.append(f"- **Generated:** `{formal_proofs['generated_at']}`")
            if formal_proofs.get("suites"):
                lines.extend(
                    [
                        "",
                        "| Suite | Source | Status | Passed | Failed | Ignored | Duration (s) |",
                        "| :--- | :--- | :---: | :---: | :---: | :---: | :---: |",
                    ]
                )
                for s in formal_proofs["suites"]:
                    passed_s = str(s["passed"]) if s["passed"] is not None else "—"
                    failed_s = str(s["failed"]) if s["failed"] is not None else "—"
                    ignored_s = str(s["ignored"]) if s["ignored"] is not None else "—"
                    dur_s = s["duration_s"] or "—"
                    lines.append(
                        f"| `{s['suite']}` | `{s['source']}` | **{s['status']}** | {passed_s} | {failed_s} | {ignored_s} | {dur_s} |"
                    )
        elif formal_proofs.get("suite_files"):
            suite_list = ", ".join(f"`{p}`" for p in formal_proofs["suite_files"])
            lines.append(f"- **Discovered suites:** {suite_list}")
            lines.append("- **Report:** `docs/perf/FORMAL_PROOFS.md` pending")
        else:
            lines.append("- **Report:** `docs/perf/FORMAL_PROOFS.md` not present (optional)")

    if release_benchmarks is not None:
        lines.extend(
            [
                "",
                "---",
                "",
                "## 9. Release Benchmarks",
                "",
                f"- **Status:** **{_badge(release_benchmarks['status'])}**",
                f"- **Summary:** {release_benchmarks['summary']}",
                f"- **Benchmark suites (`tests/bench_*.rs`):** `{release_benchmarks['suite_count']}`",
            ]
        )
        if release_benchmarks.get("suite_files"):
            bench_list = ", ".join(f"`{p}`" for p in release_benchmarks["suite_files"])
            lines.append(f"- **Discovered suites:** {bench_list}")
        if release_benchmarks.get("report_exists"):
            lines.append("- **Full report:** [`docs/perf/BENCHMARKS_W29.md`](./BENCHMARKS_W29.md)")
            if release_benchmarks.get("benchmarks"):
                lines.extend(
                    [
                        "",
                        "| Benchmark | Result | Status |",
                        "| :--- | :---: | :---: |",
                    ]
                )
                for b in release_benchmarks["benchmarks"]:
                    res_val = b["result"] or "—"
                    lines.append(f"| {b['name']} | {res_val} | **{b['status']}** |")
        else:
            lines.append("- **Report:** `docs/perf/BENCHMARKS_W29.md` pending")

    if rc_artifacts is not None:
        iso_info = rc_artifacts["live_iso_manifest"]
        elf_info = rc_artifacts["elf_baselines"]
        lines.extend(
            [
                "",
                "---",
                "",
                "## 10. Live-ISO & ELF Baselines",
                "",
                f"- **Status:** **{_badge(rc_artifacts['status'])}**",
                f"- **Summary:** {rc_artifacts['summary']}",
                "",
                "| RC Artifact | State | Entries | Size (B) | Notes |",
                "| :--- | :---: | :---: | :---: | :--- |",
            ]
        )
        for item in (iso_info, elf_info):
            entries_str = str(item["entry_count"]) if item.get("entry_count") is not None else "—"
            size_str = f"{item['size_bytes']:,}" if item.get("exists") else "—"
            notes = item["error"] if item.get("error") else ("valid JSON" if item.get("valid_json") else "pending generation")
            lines.append(
                f"| `{item['path']}` | **{item['state'].upper()}** | {entries_str} | {size_str} | {notes} |"
            )

    lines.extend(
        [
            "",
            "---",
            "",
            "## Reproducing",
            "",
            "```bash",
            "python3 scripts/wave_readiness_audit.py \\",
            "  --run-tests \\",
            "  --json-out /tmp/release_readiness.json \\",
            "  --markdown-out docs/perf/RELEASE_READINESS.md",
            "```",
            "",
        ]
    )

    return "\n".join(lines)


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Aggregate SexOS release readiness metrics into JSON and Markdown."
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=DEFAULT_ROOT,
        help="Repository root directory (default: auto-detected from script location).",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        default=None,
        help="Optional path to write machine-readable JSON output.",
    )
    parser.add_argument(
        "--markdown-out",
        type=Path,
        default=None,
        help="Optional path to write executive Markdown dashboard (e.g. docs/perf/RELEASE_READINESS.md).",
    )
    parser.add_argument(
        "--run-tests",
        action="store_true",
        help="Execute core guardrail and recovery unittest suites and include results.",
    )
    parser.add_argument(
        "--ledger-prefix",
        default=DEFAULT_LEDGER_PREFIX,
        help=f"Filename prefix for recent wave ledger entries (default: {DEFAULT_LEDGER_PREFIX}).",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="Exit non-zero on WARN in addition to FAIL.",
    )
    return parser


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    report = collect_readiness_report(
        root=args.root,
        run_tests=args.run_tests,
        ledger_prefix=args.ledger_prefix,
    )
    markdown = render_markdown(report)

    if args.json_out is not None:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if args.markdown_out is not None:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_out.write_text(markdown, encoding="utf-8")
    elif args.json_out is None:
        sys.stdout.write(markdown)

    status = report["overall_status"]
    if status == "fail":
        return 1
    if args.strict and status == "warn":
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
