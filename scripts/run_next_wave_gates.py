#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unified Next-Wave Gate Runner for SexOS.

Single-command stdlib-only CLI runner that executes all core SexOS Python
guardrail, proof, scoreboard, binary-budget, x17-proof, crash-recovery,
readiness-audit, UI-naming, trend-tracker, and license/bridge test suites.

Records per-suite pass/fail/skipped status, test count, and duration_ms,
supports `--fast` (skipping slow ~30s proof suites when iterating) and
`--suite` filtering, and emits optional JSON (`--json-out`) and Markdown
(`--markdown-out`) reports.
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
