#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unified Next-Wave Gate Runner for SexOS.

Single-command stdlib-only CLI runner that executes all 20 core SexOS Python
guardrail, proof, scoreboard, binary-budget, x17-proof, crash-recovery,
readiness-audit, UI-naming, trend-tracker, license/bridge, resource-efficiency,
competitive-matrix, architecture-invariants, RC-release-gate,
kaleidoscope-conquest, GA-1.0-signoff, and gate-runner self-verification test suites.

Records per-suite pass/fail/skipped status, test count, and duration_ms,
supports `--fast` (skipping slow ~30s proof suites when iterating) and
`--suite` filtering, and emits optional JSON (`--json-out`), Markdown
(`--markdown-out`), and executive overview (`--exec-summary`) reports.
"""
from __future__ import annotations

import argparse
import dataclasses
import json
import os
import re
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable, Dict, List, Mapping, Optional, Sequence, Tuple

SCRIPT_DIR = Path(__file__).resolve().parent
DEFAULT_ROOT = SCRIPT_DIR.parent
SCHEMA_VERSION = 1
DEFAULT_TIMEOUT_S = 120.0
OUTPUT_TAIL_LINES = 25

UNITTEST_RAN_RE = re.compile(r"Ran\s+(\d+)\s+tests?\s+in\s+([0-9.]+)s")
UNITTEST_FAILURES_RE = re.compile(r"failures=(\d+)")
UNITTEST_ERRORS_RE = re.compile(r"errors=(\d+)")
UNITTEST_SKIPPED_RE = re.compile(r"skipped=(\d+)")


@dataclasses.dataclass(frozen=True)
class GateSuite:
    """Declarative metadata for one Python unittest gate suite."""

    suite_id: str
    name: str
    category: str
    path: str
    slow: bool = False
    description: str = ""


DEFAULT_SUITES: Tuple[GateSuite, ...] = (
    GateSuite(
        suite_id="kernel-guardrails",
        name="Kernel Design Guardrails",
        category="guardrail",
        path="scripts/tests/test_kernel_design_guardrails.py",
        slow=False,
        description="Kernel line budget, lock-ordering, and architectural guardrails.",
    ),
    GateSuite(
        suite_id="dependency-identity",
        name="Dependency Identity Guardrails",
        category="guardrail",
        path="scripts/tests/test_guardrail_dependency_identity.py",
        slow=False,
        description="Crate dependency identity and compatibility-crate guardrails.",
    ),
    GateSuite(
        suite_id="self-wait-source",
        name="Self-Wait Source Proof",
        category="proof",
        path="scripts/tests/test_self_wait_source.py",
        slow=True,
        description="Static source-level causal self-wait proof (~30s; skipped under --fast).",
    ),
    GateSuite(
        suite_id="self-wait-log",
        name="Self-Wait Log Proof",
        category="proof",
        path="scripts/tests/test_self_wait_log.py",
        slow=False,
        description="Causal self-wait log parser and receipt verification.",
    ),
    GateSuite(
        suite_id="runtime-proof",
        name="Runtime Proof Suite",
        category="proof",
        path="scripts/tests/test_runtime_proof.py",
        slow=True,
        description="Runtime proof verifier and negative mutation checks (~28s; skipped under --fast).",
    ),
    GateSuite(
        suite_id="scoreboard",
        name="OS-vs-Linux & Desktop UI Scoreboard",
        category="perf",
        path="scripts/tests/test_scoreboard.py",
        slow=False,
        description="KVM scoreboard harness, Desktop UI v2 metrics, and regression checks.",
    ),
    GateSuite(
        suite_id="binary-budget",
        name="ELF Binary Size Budget",
        category="perf",
        path="scripts/tests/test_binary_size_budget.py",
        slow=False,
        description="ELF section size budget parser, regression detection, and reporting.",
    ),
    GateSuite(
        suite_id="x17-proof",
        name="X17 Tether Hardware Proof",
        category="hardware",
        path="scripts/tests/test_x17_tether_proof.py",
        slow=False,
        description="X17 Wi-Fi tether hardware checklist and serial evidence verification.",
    ),
    GateSuite(
        suite_id="crash-recovery",
        name="Service Crash-Recovery Matrix",
        category="resilience",
        path="scripts/tests/test_service_recovery_matrix.py",
        slow=False,
        description="Userspace service crash-recovery matrix and restart-policy assertions.",
    ),
    GateSuite(
        suite_id="readiness-audit",
        name="Wave Readiness Audit",
        category="readiness",
        path="scripts/tests/test_wave_readiness_audit.py",
        slow=False,
        description="Unified release readiness dashboard aggregator and status rollups.",
    ),
    GateSuite(
        suite_id="ui-naming",
        name="UI Naming & Zero-Sudo Guardrails",
        category="assurance",
        path="scripts/tests/test_ui_naming_guardrails.py",
        slow=False,
        description="UI naming conventions and zero-sudo assurance guardrails.",
    ),
    GateSuite(
        suite_id="trend-tracker",
        name="Multi-Wave Performance Trend Tracker",
        category="perf",
        path="scripts/tests/test_perf_trend_tracker.py",
        slow=False,
        description="Multi-wave trend persistence, delta calculation, and ASCII sparklines.",
    ),
    GateSuite(
        suite_id="license-bridge",
        name="License & Bridge Guardrails",
        category="assurance",
        path="scripts/tests/test_license_and_bridge_guardrails.py",
        slow=False,
        description="SPDX license headers and Linux/compat bridge boundary guardrails.",
    ),
    GateSuite(
        suite_id="resource-efficiency",
        name="Resource & Architecture Efficiency Audit",
        category="efficiency",
        path="scripts/tests/test_resource_efficiency_audit.py",
        slow=False,
        description="Server monolith decomposition, kernel zero-copy adoption, and SharedFontPool audit.",
    ),
    GateSuite(
        suite_id="competitive-matrix",
        name="Competitive Matrix Generator & Verification",
        category="matrix",
        path="scripts/tests/test_competitive_matrix.py",
        slow=False,
        description="16-dimension SexOS + Kaleidoscope vs Linux/macOS/Omarchy/Chrome competitive matrix.",
    ),
    GateSuite(
        suite_id="arch-invariants",
        name="Wave 19-22 Architecture Invariants",
        category="invariants",
        path="scripts/tests/test_wave22_architecture_invariants.py",
        slow=False,
        description="Efficiency GREEN, Wave 19-21 unified live pipelines, fuzz coverage, and zero-sudo UI invariants.",
    ),
    GateSuite(
        suite_id="rc-release-gate",
        name="Wave 29 SexOS 1.0 RC Release Gate",
        category="release",
        path="scripts/tests/test_wave29_rc_gate.py",
        slow=False,
        description="SexOS 1.0 RC invariants: 3/3 efficiency GREEN, >=63 CI fuzz bins, >=31 binary budgets, >=8 formal proofs, and optional W29 RC artifacts.",
    ),
    GateSuite(
        suite_id="kaleidoscope-conquest",
        name="Wave 34 Kaleidoscope Web Conquest Gate",
        category="browser",
        path="scripts/tests/test_kaleidoscope_conquest_gate.py",
        slow=False,
        description="Kaleidoscope Web Conquest invariants: 4 WPT suites, 29 Wave 30-33 modules wired, >=20 Top-20 profiles, >=73 seeded CI fuzz bins, and zero-unsafe security boundaries.",
    ),
    GateSuite(
        suite_id="ga-1-0-signoff",
        name="Wave 39 SexOS 1.0 GA Release Sign-Off Gate",
        category="release",
        path="scripts/tests/test_wave39_ga_gate.py",
        slow=False,
        description="SexOS 1.0 GA sign-off invariants: 3/3 efficiency GREEN (>=30 SharedFontPool clients), valid aarch64-sex.json, 5 zero-unsafe aarch64 HAL files, 4 release scripts, >=83 seeded CI fuzz bins, and >=11 formal proof suites.",
    ),
    GateSuite(
        suite_id="gate-runner-self",
        name="Unified Gate Runner Self-Tests",
        category="assurance",
        path="scripts/tests/test_run_next_wave_gates.py",
        slow=False,
        description="Self-verification of the 20-suite gate runner and executive summary generator.",
    ),
)


@dataclasses.dataclass
class SuiteExecutionResult:
    """Result for a single gate suite execution (or skip/missing state)."""

    suite_id: str
    name: str
    category: str
    path: str
    slow: bool
    status: str  # "pass" | "fail" | "skipped" | "missing"
    returncode: Optional[int]
    test_count: int
    failures: int
    errors: int
    skipped_tests: int
    duration_ms: float
    reason: str = ""
    output_tail: List[str] = dataclasses.field(default_factory=list)

    def to_dict(self) -> Dict[str, Any]:
        return {
            "id": self.suite_id,
            "name": self.name,
            "category": self.category,
            "path": self.path,
            "slow": self.slow,
            "status": self.status,
            "returncode": self.returncode,
            "test_count": self.test_count,
            "failures": self.failures,
            "errors": self.errors,
            "skipped_tests": self.skipped_tests,
            "duration_ms": round(self.duration_ms, 2),
            "reason": self.reason,
            "output_tail": list(self.output_tail),
        }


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


def parse_unittest_summary(output: str) -> Dict[str, int]:
    """Extract test count, failure count, error count, and skipped count from unittest output."""
    ran_matches = UNITTEST_RAN_RE.findall(output)
    test_count = int(ran_matches[-1][0]) if ran_matches else 0

    failures = 0
    errors = 0
    skipped = 0
    for line in reversed(output.splitlines()):
        stripped = line.strip()
        if stripped.startswith("FAILED") or stripped.startswith("OK"):
            f_match = UNITTEST_FAILURES_RE.search(stripped)
            e_match = UNITTEST_ERRORS_RE.search(stripped)
            s_match = UNITTEST_SKIPPED_RE.search(stripped)
            if f_match:
                failures = int(f_match.group(1))
            if e_match:
                errors = int(e_match.group(1))
            if s_match:
                skipped = int(s_match.group(1))
            break

    return {
        "test_count": test_count,
        "failures": failures,
        "errors": errors,
        "skipped_tests": skipped,
    }


def discover_suites(
    root: Path,
    registry: Sequence[GateSuite] = DEFAULT_SUITES,
) -> List[Tuple[GateSuite, bool]]:
    """Return `(suite, exists_on_disk)` pairs for all registered gate suites."""
    discovered: List[Tuple[GateSuite, bool]] = []
    for suite in registry:
        exists = (root / suite.path).is_file()
        discovered.append((suite, exists))
    return discovered


def _normalize_suite_selectors(raw_selectors: Optional[Sequence[str]]) -> List[str]:
    if not raw_selectors:
        return []
    tokens: List[str] = []
    for item in raw_selectors:
        for part in item.split(","):
            cleaned = part.strip()
            if cleaned:
                tokens.append(cleaned)
    return tokens


def _suite_matches_selector(suite: GateSuite, selector: str) -> bool:
    sel = selector.lower()
    path_obj = Path(suite.path)
    candidates = {
        suite.suite_id.lower(),
        suite.category.lower(),
        suite.path.lower(),
        path_obj.name.lower(),
        path_obj.stem.lower(),
    }
    return sel in candidates


def filter_suites(
    suites: Sequence[GateSuite],
    *,
    fast: bool = False,
    selected_suites: Optional[Sequence[str]] = None,
) -> Tuple[List[GateSuite], List[Tuple[GateSuite, str]]]:
    """Filter suites by `--suite` selectors and `--fast` mode.

    Returns `(to_run, skipped_with_reason)`.
    Raises `ValueError` if any selector in `selected_suites` matches no suite.
    """
    selectors = _normalize_suite_selectors(selected_suites)
    if selectors:
        unknown: List[str] = []
        matched_ids: set[str] = set()
        for sel in selectors:
            hits = [s for s in suites if _suite_matches_selector(s, sel)]
            if not hits:
                unknown.append(sel)
            else:
                for hit in hits:
                    matched_ids.add(hit.suite_id)
        if unknown:
            valid_ids = ", ".join(s.suite_id for s in suites)
            raise ValueError(
                f"Unknown suite selector(s): {', '.join(unknown)}. Valid suite IDs: {valid_ids}"
            )
        pool = [s for s in suites if s.suite_id in matched_ids]
    else:
        pool = list(suites)

    to_run: List[GateSuite] = []
    skipped: List[Tuple[GateSuite, str]] = []
    for suite in pool:
        if fast and suite.slow:
            skipped.append((suite, "slow suite skipped under --fast"))
        else:
            to_run.append(suite)
    return to_run, skipped


def build_subprocess_env(root: Path, base_env: Optional[Mapping[str, str]] = None) -> Dict[str, str]:
    """Build subprocess environment with scripts/ and scripts/tests/ on PYTHONPATH."""
    env = dict(os.environ if base_env is None else base_env)
    extra_paths = [str(root / "scripts" / "tests"), str(root / "scripts")]
    existing = env.get("PYTHONPATH", "")
    parts = [p for p in extra_paths if p]
    if existing:
        parts.append(existing)
    env["PYTHONPATH"] = os.pathsep.join(parts)
    return env


def run_single_suite(
    suite: GateSuite,
    root: Path,
    *,
    python_executable: str = sys.executable,
    timeout_s: float = DEFAULT_TIMEOUT_S,
    runner: Optional[Callable[..., subprocess.CompletedProcess[str]]] = None,
) -> SuiteExecutionResult:
    """Execute one unittest suite file and capture structured metrics."""
    suite_file = root / suite.path
    if not suite_file.is_file():
        return SuiteExecutionResult(
            suite_id=suite.suite_id,
            name=suite.name,
            category=suite.category,
            path=suite.path,
            slow=suite.slow,
            status="missing",
            returncode=None,
            test_count=0,
            failures=0,
            errors=0,
            skipped_tests=0,
            duration_ms=0.0,
            reason=f"suite file not found: {suite.path}",
            output_tail=[],
        )

    cmd = [python_executable, "-m", "unittest", suite.path]
    env = build_subprocess_env(root)
    exec_fn = subprocess.run if runner is None else runner

    t0 = time.monotonic()
    try:
        proc = exec_fn(
            cmd,
            cwd=root,
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout_s,
        )
        duration_ms = (time.monotonic() - t0) * 1000.0
    except subprocess.TimeoutExpired as exc:
        duration_ms = (time.monotonic() - t0) * 1000.0
        tail_text = (exc.stderr or "") + "\n" + (exc.stdout or "")
        tail = [line for line in tail_text.splitlines() if line.strip()][-OUTPUT_TAIL_LINES:]
        return SuiteExecutionResult(
            suite_id=suite.suite_id,
            name=suite.name,
            category=suite.category,
            path=suite.path,
            slow=suite.slow,
            status="fail",
            returncode=124,
            test_count=0,
            failures=0,
            errors=1,
            skipped_tests=0,
            duration_ms=duration_ms,
            reason=f"timed out after {timeout_s:.1f}s",
            output_tail=tail,
        )

    combined = "\n".join(part for part in (proc.stdout, proc.stderr) if part)
    parsed = parse_unittest_summary(combined)
    tail = combined.splitlines()[-OUTPUT_TAIL_LINES:]

    if proc.returncode == 0:
        status = "pass"
        reason = ""
    else:
        status = "fail"
        reason = f"exited with code {proc.returncode}"

    return SuiteExecutionResult(
        suite_id=suite.suite_id,
        name=suite.name,
        category=suite.category,
        path=suite.path,
        slow=suite.slow,
        status=status,
        returncode=proc.returncode,
        test_count=parsed["test_count"],
        failures=parsed["failures"],
        errors=parsed["errors"],
        skipped_tests=parsed["skipped_tests"],
        duration_ms=duration_ms,
        reason=reason,
        output_tail=tail,
    )


def aggregate_report(
    results: Sequence[SuiteExecutionResult],
    *,
    root: Path,
    fast: bool,
    generated_at: Optional[str] = None,
    git_meta: Optional[Mapping[str, Optional[str]]] = None,
) -> Dict[str, Any]:
    """Aggregate per-suite results into the unified JSON report schema."""
    passed_suites = sum(1 for r in results if r.status == "pass")
    failed_suites = sum(1 for r in results if r.status == "fail")
    skipped_suites = sum(1 for r in results if r.status == "skipped")
    missing_suites = sum(1 for r in results if r.status == "missing")
    executed_suites = passed_suites + failed_suites

    total_tests = sum(r.test_count for r in results)
    failed_tests = sum(r.failures for r in results)
    error_tests = sum(r.errors for r in results)
    skipped_tests = sum(r.skipped_tests for r in results)
    passed_tests = max(0, total_tests - failed_tests - error_tests - skipped_tests)
    total_duration_ms = sum(r.duration_ms for r in results)

    overall_status = "fail" if (failed_suites > 0 or missing_suites > 0) else "pass"

    return {
        "schema_version": SCHEMA_VERSION,
        "generated_at": generated_at or datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "mode": "fast" if fast else "full",
        "repo_root": str(root),
        "git": dict(git_meta) if git_meta is not None else _git_metadata(root),
        "overall_status": overall_status,
        "summary": {
            "total_suites": len(results),
            "executed_suites": executed_suites,
            "passed_suites": passed_suites,
            "failed_suites": failed_suites,
            "skipped_suites": skipped_suites,
            "missing_suites": missing_suites,
            "total_tests": total_tests,
            "passed_tests": passed_tests,
            "failed_tests": failed_tests,
            "error_tests": error_tests,
            "skipped_tests": skipped_tests,
            "duration_ms": round(total_duration_ms, 2),
        },
        "suites": [r.to_dict() for r in results],
    }


def execute_gates(
    root: Path,
    *,
    registry: Sequence[GateSuite] = DEFAULT_SUITES,
    fast: bool = False,
    selected_suites: Optional[Sequence[str]] = None,
    timeout_s: float = DEFAULT_TIMEOUT_S,
    fail_fast: bool = False,
    python_executable: str = sys.executable,
    runner: Optional[Callable[..., subprocess.CompletedProcess[str]]] = None,
    progress_cb: Optional[Callable[[SuiteExecutionResult], None]] = None,
) -> Dict[str, Any]:
    """Discover, filter, execute, and aggregate all selected Next-Wave gate suites."""
    to_run, skipped = filter_suites(registry, fast=fast, selected_suites=selected_suites)
    skipped_map: Dict[str, str] = {suite.suite_id: reason for suite, reason in skipped}
    run_ids = {suite.suite_id for suite in to_run}

    # Preserve registry ordering in the final report.
    selected_ordered = [s for s in registry if s.suite_id in run_ids or s.suite_id in skipped_map]

    results: List[SuiteExecutionResult] = []
    aborted = False
    for suite in selected_ordered:
        if suite.suite_id in skipped_map:
            res = SuiteExecutionResult(
                suite_id=suite.suite_id,
                name=suite.name,
                category=suite.category,
                path=suite.path,
                slow=suite.slow,
                status="skipped",
                returncode=None,
                test_count=0,
                failures=0,
                errors=0,
                skipped_tests=0,
                duration_ms=0.0,
                reason=skipped_map[suite.suite_id],
                output_tail=[],
            )
        elif aborted:
            res = SuiteExecutionResult(
                suite_id=suite.suite_id,
                name=suite.name,
                category=suite.category,
                path=suite.path,
                slow=suite.slow,
                status="skipped",
                returncode=None,
                test_count=0,
                failures=0,
                errors=0,
                skipped_tests=0,
                duration_ms=0.0,
                reason="skipped after earlier failure (--fail-fast)",
                output_tail=[],
            )
        else:
            res = run_single_suite(
                suite,
                root,
                python_executable=python_executable,
                timeout_s=timeout_s,
                runner=runner,
            )
            if fail_fast and res.status in ("fail", "missing"):
                aborted = True

        results.append(res)
        if progress_cb is not None:
            progress_cb(res)

    return aggregate_report(results, root=root, fast=fast)


def render_markdown(report: Mapping[str, Any]) -> str:
    """Render the unified gate report as a crisp Markdown summary."""
    summary = report["summary"]
    git_meta = report.get("git") or {}
    branch = git_meta.get("branch") or "unknown"
    head = git_meta.get("head") or "unknown"
    overall = str(report["overall_status"]).upper()
    mode = str(report["mode"])
    generated_at = str(report["generated_at"])

    lines: List[str] = [
        "# SexOS Next-Wave Unified Gate Report",
        "",
        "> **Machine-generated by `scripts/run_next_wave_gates.py`.**",
        "",
        f"- **Overall Gate:** **{overall}**",
        f"- **Mode:** `{mode}`",
        f"- **Git:** `{branch}` @ `{head}`",
        f"- **Generated:** `{generated_at}`",
        (
            f"- **Suites:** `{summary['passed_suites']}` passed, "
            f"`{summary['failed_suites']}` failed, "
            f"`{summary['skipped_suites']}` skipped, "
            f"`{summary['missing_suites']}` missing "
            f"(total `{summary['total_suites']}`)"
        ),
        (
            f"- **Tests:** `{summary['passed_tests']}` / `{summary['total_tests']}` passed "
            f"(`{summary['failed_tests']}` failures, `{summary['error_tests']}` errors, "
            f"`{summary['skipped_tests']}` skipped) in `{summary['duration_ms']:.1f} ms`"
        ),
        "",
        "## Suite Results",
        "",
        "| Suite | Category | Status | Tests | Duration (ms) | Notes |",
        "| --- | --- | --- | ---: | ---: | --- |",
    ]

    for suite in report["suites"]:
        status_badge = str(suite["status"]).upper()
        tests_col = str(suite["test_count"]) if suite["status"] in ("pass", "fail") else "-"
        dur_col = f"{suite['duration_ms']:.1f}" if suite["status"] in ("pass", "fail") else "-"
        notes = suite.get("reason") or ("slow" if suite.get("slow") else "")
        lines.append(
            f"| `{suite['id']}` | {suite['category']} | **{status_badge}** "
            f"| {tests_col} | {dur_col} | {notes} |"
        )

    failed_entries = [s for s in report["suites"] if s["status"] in ("fail", "missing")]
    if failed_entries:
        lines.extend(["", "## Failures", ""])
        for entry in failed_entries:
            lines.append(f"### `{entry['id']}` ({entry['path']})")
            lines.append("")
            if entry.get("reason"):
                lines.append(f"- Reason: {entry['reason']}")
            tail = entry.get("output_tail") or []
            if tail:
                lines.append("")
                lines.append("```text")
                lines.extend(tail)
                lines.append("```")
            lines.append("")

    return "\n".join(lines).rstrip() + "\n"


def _clean_md_cell(cell: str) -> str:
    return cell.strip().replace("**", "").replace("`", "").strip()


def parse_scoreboard_summary(scoreboard_text: str) -> Dict[str, Any]:
    """Extract headline KVM coverage, Desktop UI budgets, SIMD speedups, and Climax TCG ratios."""
    summary: Dict[str, Any] = {
        "kvm_coverage": None,
        "desktop_ui_budgets": None,
        "climax_compute_tcg": None,
        "climax_cache_tcg": None,
        "desktop_ui_rows": [],
    }
    if not scoreboard_text:
        return summary

    kvm_match = re.search(r"KVM Coverage:\*\*\s*`([^`]+)`([^\n]*)", scoreboard_text)
    if kvm_match:
        summary["kvm_coverage"] = f"{kvm_match.group(1)}{kvm_match.group(2).strip() and ' ' + kvm_match.group(2).strip() or ''}".strip()

    ui_match = re.search(r"Desktop UI & Interactive Budgets:\*\*\s*`([^`]+)`([^\n]*)", scoreboard_text)
    if ui_match:
        summary["desktop_ui_budgets"] = f"{ui_match.group(1)}{ui_match.group(2).strip() and ' ' + ui_match.group(2).strip() or ''}".strip()

    comp_match = re.search(
        r"\|\s*8\s*\|\s*Climax compute ratio[^|]*\|[^|]*\|[^|]*\|[^|]*\|[^|]*\|[^|]*\|\s*([^|]+?)\s*\|",
        scoreboard_text,
    )
    if comp_match:
        summary["climax_compute_tcg"] = _clean_md_cell(comp_match.group(1))

    cache_match = re.search(
        r"\|\s*8\s*\|\s*Climax cache/memory ratio[^|]*\|[^|]*\|[^|]*\|[^|]*\|[^|]*\|[^|]*\|\s*([^|]+?)\s*\|",
        scoreboard_text,
    )
    if cache_match:
        summary["climax_cache_tcg"] = _clean_md_cell(cache_match.group(1))

    in_ui_section = False
    for line in scoreboard_text.splitlines():
        stripped = line.strip()
        if stripped.startswith("## Desktop UI & Interactive Responsiveness"):
            in_ui_section = True
            continue
        if in_ui_section and (stripped.startswith("---") or stripped.startswith("## ")):
            break
        if in_ui_section and stripped.startswith("|"):
            parts = [p.strip() for p in stripped.strip("|").split("|")]
            if len(parts) >= 8 and parts[0] != "Component" and not parts[0].startswith(":---"):
                notes = _clean_md_cell(parts[7])
                speedup_match = re.search(r"(\d+(?:\.\d+)?x\s+vs\s+[^()]+)", notes)
                summary["desktop_ui_rows"].append(
                    {
                        "component": _clean_md_cell(parts[0]),
                        "metric": _clean_md_cell(parts[1]),
                        "measured": _clean_md_cell(parts[4]),
                        "budget": _clean_md_cell(parts[5]),
                        "status": _clean_md_cell(parts[6]),
                        "speedup": speedup_match.group(1).strip() if speedup_match else "",
                        "notes": notes,
                    }
                )

    return summary


def parse_readiness_summary(readiness_text: str) -> Dict[str, Any]:
    """Extract overall status, gate rollup counts, and area summaries from RELEASE_READINESS.md."""
    summary: Dict[str, Any] = {
        "overall_status": None,
        "rollup": {},
        "rollup_text": None,
        "areas": [],
    }
    if not readiness_text:
        return summary

    status_match = re.search(r"Overall Status:\s*\*\*([A-Z]+)\*\*", readiness_text)
    if status_match:
        summary["overall_status"] = status_match.group(1)

    rollup_match = re.search(r"Gate Rollup:\*\*\s*([^\n]+)", readiness_text)
    if rollup_match:
        raw_rollup = rollup_match.group(1).strip()
        summary["rollup_text"] = raw_rollup
        for label in ("GREEN", "WARN", "FAIL", "SKIPPED"):
            cnt_match = re.search(rf"`(\d+)`\s*{label}", raw_rollup)
            if cnt_match:
                summary["rollup"][label.lower()] = int(cnt_match.group(1))

    in_exec_table = False
    for line in readiness_text.splitlines():
        stripped = line.strip()
        if stripped.startswith("| Area | Status |"):
            in_exec_table = True
            continue
        if in_exec_table:
            if not stripped.startswith("|"):
                break
            parts = [p.strip() for p in stripped.strip("|").split("|")]
            if len(parts) >= 3 and not parts[0].startswith(":---"):
                summary["areas"].append(
                    {
                        "area": _clean_md_cell(parts[0]),
                        "status": _clean_md_cell(parts[1]),
                        "summary": _clean_md_cell(parts[2]),
                    }
                )

    return summary


def load_exec_summary_inputs(
    root: Path,
    *,
    trends_path: Optional[Path] = None,
    scoreboard_path: Optional[Path] = None,
    readiness_path: Optional[Path] = None,
) -> Dict[str, Any]:
    """Read docs/perf/trends.json, SCOREBOARD.md, and RELEASE_READINESS.md for executive summary."""
    t_path = trends_path if trends_path is not None else root / "docs" / "perf" / "trends.json"
    s_path = scoreboard_path if scoreboard_path is not None else root / "docs" / "perf" / "SCOREBOARD.md"
    r_path = readiness_path if readiness_path is not None else root / "docs" / "perf" / "RELEASE_READINESS.md"

    trends_data: Dict[str, Any] = {}
    if t_path.is_file():
        try:
            loaded = json.loads(t_path.read_text(encoding="utf-8"))
            if isinstance(loaded, dict):
                trends_data = loaded
        except (OSError, json.JSONDecodeError):
            trends_data = {}

    scoreboard_text = s_path.read_text(encoding="utf-8") if s_path.is_file() else ""
    readiness_text = r_path.read_text(encoding="utf-8") if r_path.is_file() else ""

    return {
        "trends": trends_data,
        "scoreboard": parse_scoreboard_summary(scoreboard_text),
        "readiness": parse_readiness_summary(readiness_text),
        "sources": {
            "trends_json": t_path.is_file(),
            "scoreboard_md": s_path.is_file(),
            "readiness_md": r_path.is_file(),
        },
    }


def _fmt_signed_int(delta: int) -> str:
    return f"+{delta:,}" if delta > 0 else f"{delta:,}"


def _fmt_pct_delta(base: float, latest: float) -> str:
    if base == 0:
        return "n/a"
    pct = ((latest - base) / base) * 100.0
    sign = "+" if pct > 0 else ""
    return f"{sign}{pct:.1f}%"


def render_executive_summary(
    report: Mapping[str, Any],
    inputs: Mapping[str, Any],
) -> str:
    """Render a concise executive Markdown overview from trends, scoreboard, readiness, and gate results."""
    summary = report["summary"]
    git_meta = report.get("git") or {}
    branch = git_meta.get("branch") or "unknown"
    head = git_meta.get("head") or "unknown"
    overall_gate = str(report["overall_status"]).upper()
    mode = str(report["mode"])
    generated_at = str(report["generated_at"])

    trends = inputs.get("trends") or {}
    waves = trends.get("waves") if isinstance(trends.get("waves"), list) else []
    baseline = waves[0] if waves else {}
    latest = waves[-1] if waves else {}

    scoreboard = inputs.get("scoreboard") or {}
    readiness = inputs.get("readiness") or {}

    base_label = str(baseline.get("label") or "Baseline")
    latest_label = str(latest.get("label") or "Latest")
    latest_rev = str(latest.get("git_rev") or head)
    readiness_status = readiness.get("overall_status") or "UNKNOWN"

    lines: List[str] = [
        "# SexOS Multi-Wave Executive Summary",
        "",
        "> **Machine-generated by `scripts/run_next_wave_gates.py --exec-summary`.**",
        "> Synthesizes [`docs/perf/trends.json`](./trends.json), [`docs/perf/SCOREBOARD.md`](./SCOREBOARD.md), "
        "[`docs/perf/RELEASE_READINESS.md`](./RELEASE_READINESS.md), and the live 20-suite gate run.",
        "",
        f"- **Progression:** `{base_label}` -> **{latest_label}** (`{len(waves)}` tracked snapshots, latest `@ {latest_rev}`)",
        f"- **Unified Gate Status:** **{overall_gate}** (`{mode}` mode: `{summary['passed_suites']}/{summary['executed_suites']}` executed suites passed, `{summary['skipped_suites']}` skipped, `{summary['missing_suites']}` missing, `{summary['total_suites']}` total; `{summary['passed_tests']}/{summary['total_tests']}` tests in `{summary['duration_ms']:.1f} ms`)",
        f"- **Release Readiness:** **{readiness_status}**"
        + (f" ({readiness['rollup_text']})" if readiness.get("rollup_text") else ""),
        f"- **Git / Generated:** `{branch}` @ `{head}` (`{generated_at}`)",
        "",
        f"## Key Improvements ({base_label} -> {latest_label})",
        "",
        "| Area | Metric | Baseline | Latest | Change / Speedup |",
        "| :--- | :--- | :---: | :---: | :--- |",
    ]

    if baseline and latest:
        b_k = baseline.get("kernel") or {}
        l_k = latest.get("kernel") or {}
        if "non_blank_lines" in b_k and "non_blank_lines" in l_k:
            b_lines = int(b_k["non_blank_lines"])
            l_lines = int(l_k["non_blank_lines"])
            budget = int(l_k.get("budget", 24700))
            headroom = int(l_k.get("headroom_lines", budget - l_lines))
            util = float(l_k.get("utilization_pct", (l_lines / budget * 100.0) if budget else 0.0))
            delta_lines = l_lines - b_lines
            lines.append(
                f"| **Kernel Budget** | Non-blank Rust lines (`kernel/src`) | `{b_lines:,}` / `{budget:,}` "
                f"| **`{l_lines:,}`** / `{budget:,}` | `{_fmt_signed_int(delta_lines)}` lines ({_fmt_pct_delta(b_lines, l_lines)}); "
                f"`{headroom}` lines headroom (`{util:.2f}%`) |"
            )

        b_ui = baseline.get("desktop_ui") or {}
        l_ui = latest.get("desktop_ui") or {}
        if b_ui.get("sexdisplay_alpha_over_1080p_ms") and l_ui.get("sexdisplay_alpha_over_1080p_ms"):
            b_val = float(b_ui["sexdisplay_alpha_over_1080p_ms"])
            l_val = float(l_ui["sexdisplay_alpha_over_1080p_ms"])
            speedup = b_val / l_val if l_val > 0 else 0.0
            lines.append(
                f"| **SIMD Display** | 1080p alpha-over frame time | `{b_val:.2f} ms` | **`{l_val:.2f} ms`** "
                f"| **{speedup:.2f}x faster** (`{_fmt_pct_delta(b_val, l_val)}`, budget `<= 4.0 ms`) |"
            )
        if b_ui.get("sexdisplay_glass_blur_1080p_ms") and l_ui.get("sexdisplay_glass_blur_1080p_ms"):
            b_val = float(b_ui["sexdisplay_glass_blur_1080p_ms"])
            l_val = float(l_ui["sexdisplay_glass_blur_1080p_ms"])
            speedup = b_val / l_val if l_val > 0 else 0.0
            lines.append(
                f"| **SIMD Display** | 1080p glass-blur frame time | `{b_val:.2f} ms` | **`{l_val:.2f} ms`** "
                f"| **{speedup:.2f}x faster** (`{_fmt_pct_delta(b_val, l_val)}`, budget `<= 8.0 ms`) |"
            )
        if b_ui.get("swar_elf_scan_mb_s") and l_ui.get("swar_elf_scan_mb_s"):
            b_val = float(b_ui["swar_elf_scan_mb_s"])
            l_val = float(l_ui["swar_elf_scan_mb_s"])
            speedup = l_val / b_val if b_val > 0 else 0.0
            lines.append(
                f"| **SWAR Loader** | `sex-pdx` ELF opcode scan | `{b_val:,.1f} MB/s` | **`{l_val:,.1f} MB/s`** "
                f"| **{speedup:.2f}x faster** (`{_fmt_pct_delta(b_val, l_val)}`, budget `>= 2,000 MB/s`) |"
            )

        b_f = baseline.get("fuzz") or {}
        l_f = latest.get("fuzz") or {}
        if "target_count" in b_f and "target_count" in l_f:
            b_tgt = int(b_f["target_count"])
            l_tgt = int(l_f["target_count"])
            l_seeded = int(l_f.get("seeded_target_count", l_tgt))
            b_seeds = int(b_f.get("total_seed_files", 0))
            l_seeds = int(l_f.get("total_seed_files", 0))
            lines.append(
                f"| **Fuzz Coverage** | Seeded fuzz targets / corpus | `{b_tgt}` targets (`{b_seeds}` seeds) "
                f"| **`{l_seeded}/{l_tgt}`** (`{l_seeds}` seeds) "
                f"| `{_fmt_signed_int(l_tgt - b_tgt)}` targets (`{_fmt_pct_delta(b_tgt, l_tgt)}`), "
                f"`{_fmt_signed_int(l_seeds - b_seeds)}` seeds (`{_fmt_pct_delta(b_seeds, l_seeds)}`) |"
            )

        b_t = baseline.get("tests") or {}
        l_t = latest.get("tests") or {}
        if "test_method_count" in b_t and "test_method_count" in l_t:
            b_m = int(b_t["test_method_count"])
            l_m = int(l_t["test_method_count"])
            b_files = int(b_t.get("test_file_count", 0))
            l_files = int(l_t.get("test_file_count", 0))
            lines.append(
                f"| **Automated Tests** | Python test methods / files | `{b_m:,}` (`{b_files}` files) "
                f"| **`{l_m:,}`** (`{l_files}` files) "
                f"| `{_fmt_signed_int(l_m - b_m)}` methods (`{_fmt_pct_delta(b_m, l_m)}`), "
                f"`{_fmt_signed_int(l_files - b_files)}` files |"
            )

        b_h = baseline.get("handoff") or {}
        l_h = latest.get("handoff") or {}
        if "total_ledger_files" in b_h and "total_ledger_files" in l_h:
            b_led = int(b_h["total_ledger_files"])
            l_led = int(l_h["total_ledger_files"])
            lines.append(
                f"| **Engineering Ledgers** | Handoff ledger receipts | `{b_led:,}` | **`{l_led:,}`** "
                f"| `{_fmt_signed_int(l_led - b_led)}` wave ledgers (`{_fmt_pct_delta(b_led, l_led)}`) |"
            )
    else:
        lines.append("| *Trends* | `docs/perf/trends.json` | — | — | *not available* |")

    if len(waves) > 1:
        lines.extend(
            [
                "",
                "## Wave-by-Wave Trajectory",
                "",
                "| Wave | Commit | Kernel Lines (Headroom) | Fuzz Targets (Seeds) | Test Methods | Ledgers |",
                "| :--- | :---: | :---: | :---: | ---: | ---: |",
            ]
        )
        for wave in waves:
            w_label = str(wave.get("label") or wave.get("wave_id") or "?")
            w_rev = str(wave.get("git_rev") or "—")
            w_k = wave.get("kernel") or {}
            w_f = wave.get("fuzz") or {}
            w_t = wave.get("tests") or {}
            w_h = wave.get("handoff") or {}
            k_str = (
                f"{int(w_k['non_blank_lines']):,} ({int(w_k.get('headroom_lines', 0))})"
                if "non_blank_lines" in w_k
                else "—"
            )
            f_str = (
                f"{int(w_f['target_count'])} ({int(w_f.get('total_seed_files', 0))})"
                if "target_count" in w_f
                else "—"
            )
            t_str = f"{int(w_t['test_method_count']):,}" if "test_method_count" in w_t else "—"
            h_str = f"{int(w_h['total_ledger_files']):,}" if "total_ledger_files" in w_h else "—"
            lines.append(f"| {w_label} | `{w_rev}` | {k_str} | {f_str} | {t_str} | {h_str} |")

    lines.extend(["", "## Scoreboard & Readiness Highlights", ""])
    if scoreboard.get("desktop_ui_budgets"):
        lines.append(f"- **Desktop UI Budgets (`SCOREBOARD.md`):** {scoreboard['desktop_ui_budgets']}")
    if scoreboard.get("climax_compute_tcg") or scoreboard.get("climax_cache_tcg"):
        lines.append(
            f"- **Climax TCG Ratios (SexOS / Linux):** Compute **{scoreboard.get('climax_compute_tcg') or 'n/a'}**, "
            f"Cache/Memory **{scoreboard.get('climax_cache_tcg') or 'n/a'}**"
        )
    if scoreboard.get("kvm_coverage"):
        lines.append(f"- **KVM `-cpu host` Coverage:** {scoreboard['kvm_coverage']}")

    areas = readiness.get("areas") or []
    if areas:
        lines.extend(
            [
                "",
                "| Readiness Area | Status | Summary |",
                "| :--- | :---: | :--- |",
            ]
        )
        for item in areas:
            lines.append(f"| {item['area']} | **{item['status']}** | {item['summary']} |")

    lines.extend(
        [
            "",
            "## Gate Runner Snapshot",
            "",
            f"- **Command Mode:** `{mode}` — **{overall_gate}**",
            (
                f"- **Suites:** `{summary['passed_suites']}` passed, `{summary['failed_suites']}` failed, "
                f"`{summary['skipped_suites']}` skipped, `{summary['missing_suites']}` missing "
                f"(registered `{summary['total_suites']}`)"
            ),
            (
                f"- **Tests Executed:** `{summary['passed_tests']}` / `{summary['total_tests']}` passed "
                f"in `{summary['duration_ms']:.1f} ms`"
            ),
        ]
    )

    return "\n".join(lines).rstrip() + "\n"


def format_console_line(res: SuiteExecutionResult) -> str:
    """Format a compact one-line progress summary for terminal output."""
    badge = res.status.upper().ljust(7)
    if res.status in ("pass", "fail"):
        return (
            f"[gate] {badge} {res.suite_id:<20} "
            f"tests={res.test_count:<4} {res.duration_ms:8.1f} ms  ({res.path})"
        )
    return f"[gate] {badge} {res.suite_id:<20} {res.reason}"


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Run all core SexOS Next-Wave Python gate suites in one command.",
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=DEFAULT_ROOT,
        help="Repository root directory (defaults to parent of scripts/).",
    )
    parser.add_argument(
        "--fast",
        action="store_true",
        help="Skip slow ~30s proof suites (test_self_wait_source.py, test_runtime_proof.py).",
    )
    parser.add_argument(
        "--suite",
        action="append",
        default=[],
        help="Filter to specific suite ID(s), category, or filename (repeatable or comma-separated).",
    )
    parser.add_argument(
        "--list",
        action="store_true",
        help="List all registered gate suites and exit.",
    )
    parser.add_argument(
        "--fail-fast",
        action="store_true",
        help="Stop running further suites after the first failure.",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=DEFAULT_TIMEOUT_S,
        help=f"Per-suite timeout in seconds (default: {DEFAULT_TIMEOUT_S:.0f}).",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        default=None,
        help="Optional path to write the structured JSON report.",
    )
    parser.add_argument(
        "--markdown-out",
        type=Path,
        default=None,
        help="Optional path to write the Markdown summary report.",
    )
    parser.add_argument(
        "--exec-summary",
        type=Path,
        default=None,
        help="Optional path to write the executive Markdown overview from trends, scoreboard, readiness, and gate results.",
    )
    parser.add_argument(
        "--quiet",
        action="store_true",
        help="Suppress per-suite progress lines on stdout.",
    )
    return parser


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)
    root = args.root.resolve()

    if args.list:
        for suite, exists in discover_suites(root):
            flags = []
            if suite.slow:
                flags.append("slow")
            if not exists:
                flags.append("MISSING")
            flag_str = f" [{', '.join(flags)}]" if flags else ""
            print(f"{suite.suite_id:<20} {suite.category:<10} {suite.path}{flag_str}")
        return 0

    def _on_progress(res: SuiteExecutionResult) -> None:
        if not args.quiet:
            print(format_console_line(res), flush=True)

    try:
        report = execute_gates(
            root,
            fast=args.fast,
            selected_suites=args.suite,
            timeout_s=args.timeout,
            fail_fast=args.fail_fast,
            progress_cb=_on_progress,
        )
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    if args.json_out is not None:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if args.markdown_out is not None:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_out.write_text(render_markdown(report), encoding="utf-8")

    if args.exec_summary is not None:
        exec_inputs = load_exec_summary_inputs(root)
        args.exec_summary.parent.mkdir(parents=True, exist_ok=True)
        args.exec_summary.write_text(
            render_executive_summary(report, exec_inputs),
            encoding="utf-8",
        )

    summary = report["summary"]
    if not args.quiet:
        print(
            f"[gate] OVERALL={report['overall_status'].upper()} "
            f"mode={report['mode']} "
            f"suites={summary['passed_suites']}/{summary['executed_suites']} passed "
            f"(skipped={summary['skipped_suites']}, missing={summary['missing_suites']}) "
            f"tests={summary['passed_tests']}/{summary['total_tests']} "
            f"duration={summary['duration_ms']:.1f} ms"
        )

    return 0 if report["overall_status"] == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())
