#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unified Formal Verification Proof Runner for SexOS.

Executes all 12 formal verification proof suites (9 standalone `rustc`
suites compiled into a temporary directory that is always cleaned up afterward,
plus 3 `cargo test` integration suites), parses exact passed/failed/ignored
counts and wall-clock durations, and emits optional Markdown and JSON reports.

Exit code is 0 iff every selected suite (12/12 by default) compiles, executes,
reports at least one passing proof, and has zero failures.
"""
from __future__ import annotations

import argparse
import dataclasses
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple

SCRIPT_DIR = Path(__file__).resolve().parent
DEFAULT_ROOT = SCRIPT_DIR.parent
SCHEMA_VERSION = 1
DEFAULT_TIMEOUT_S = 300.0
OUTPUT_TAIL_LINES = 30

TEST_RESULT_RE = re.compile(
    r"test result:\s+(ok|FAILED)\.\s+"
    r"(\d+)\s+passed;\s+"
    r"(\d+)\s+failed;\s+"
    r"(\d+)\s+ignored;\s+"
    r"(\d+)\s+measured;\s+"
    r"(\d+)\s+filtered out"
    r"(?:;\s+finished in\s+([0-9.]+)s)?"
)


@dataclasses.dataclass(frozen=True)
class FormalSuite:
    """Declarative specification for one formal verification proof suite."""

    suite_id: str
    name: str
    source_path: str
    runner: str  # "rustc" or "cargo"
    cargo_args: Tuple[str, ...] = ()
    description: str = ""

    def command_display(self) -> str:
        if self.runner == "rustc":
            return f"rustc --edition=2021 --test {self.source_path}"
        return "cargo " + " ".join(self.cargo_args)


FORMAL_SUITES: Tuple[FormalSuite, ...] = (
    FormalSuite(
        suite_id="kernel-invariants",
        name="Kernel Security & Lock-Free Invariants",
        source_path="tests/formal_kernel_invariants.rs",
        runner="rustc",
        description="CapFastCache shadow-model equivalence, CpuHardening 32,768-state audit, IOMMU overlap, and ZcRing SPSC linearizability.",
    ),
    FormalSuite(
        suite_id="zc-transport",
        name="Silk Zero-Copy Transport & Batch Codec",
        source_path="tests/formal_zc_transport.rs",
        runner="rustc",
        description="Zero-copy SPSC ring transport concurrency, backpressure, scatter-gather, and wire-frame batch codec proofs.",
    ),
    FormalSuite(
        suite_id="sexfiles-aead-btree",
        name="SexFiles AEAD, Compression & B+Tree",
        source_path="tests/formal_sexfiles_aead_btree.rs",
        runner="rustc",
        description="Storage AEAD crypto extents, compression, B+Tree extent mapping, snapshot diff, and quota accounting proofs.",
    ),
    FormalSuite(
        suite_id="patchwork-delta-trust",
        name="Patchwork OTA Delta & Trust Store",
        source_path="tests/formal_patchwork_delta_trust.rs",
        runner="rustc",
        description="OTA delta hotswap integrity, M-of-N anti-rollback trust store, and deterministic SemVer graft resolution proofs.",
    ),
    FormalSuite(
        suite_id="sexnet-security",
        name="SexNet WireGuard, QoS & DoH/DoQ",
        source_path="tests/formal_sexnet_security.rs",
        runner="rustc",
        description="RFC 6479 256-bit replay window, WireGuard LPM routing, CoDel/DRR QoS starvation-freedom, and DoH/DoQ wire safety.",
    ),
    FormalSuite(
        suite_id="collar-zero-trust",
        name="Collar Zero-Trust Sandbox & Audit Chain",
        source_path="servers/collar/tests/formal_zero_trust.rs",
        runner="cargo",
        cargo_args=(
            "test",
            "--manifest-path",
            "servers/collar/Cargo.toml",
            "--test",
            "formal_zero_trust",
        ),
        description="Path-jail escape impossibility, network allowlist boundaries, screen-lock revocation, and tamper-evident AuditRing.",
    ),
    FormalSuite(
        suite_id="web-origin-isolation",
        name="SexWeb Browser Origin Isolation",
        source_path="crates/sex-web/tests/formal_origin_isolation.rs",
        runner="cargo",
        cargo_args=(
            "test",
            "--locked",
            "-p",
            "sex-web",
            "--test",
            "formal_origin_isolation",
        ),
        description="SXCH cinema handoff, autofill/passkey zero-leakage, Privacy Shields v2, WebAuthn SignCount, and Fetch CORS.",
    ),
    FormalSuite(
        suite_id="wasm-guard-elision",
        name="SexWasm Peephole, Guard-Page & SIMD128",
        source_path="crates/sex-wasm/tests/formal_guard_elision.rs",
        runner="cargo",
        cargo_args=(
            "test",
            "--locked",
            "-p",
            "sex-wasm",
            "--test",
            "formal_guard_elision",
        ),
        description="Peephole optimizer semantic equivalence, 4 GiB guard-page bounds-check elision soundness, and SIMD128/Atomics safety.",
    ),
    FormalSuite(
        suite_id="w24-w28-invariants",
        name="Wave 24-28 Security Boundaries",
        source_path="tests/formal_w24_w28_invariants.rs",
        runner="rustc",
        description=(
            "Wave 24-28 security boundaries (sex-archive Zip-Slip/Zip-Bomb, "
            "sex-wasm WASI Preview 2 jail & Component Model linear handles, "
            "sexfiles FDE PCR & MirrorPool bit-rot healing, collar AiAgentGuard "
            "taint firewall, pdf_redact cryptographic zero-residue redaction)."
        ),
    ),
    FormalSuite(
        suite_id="kaleidoscope-conquest",
        name="Wave 30-32 Kaleidoscope Conquest Security Boundaries",
        source_path="tests/formal_kaleidoscope_conquest.rs",
        runner="rustc",
        description=(
            "Wave 30-32 Kaleidoscope browser security boundaries "
            "(webcrypto_subtle AES-256-GCM tamper/zeroize & non-extractable keys, "
            "editing_forms HTML XSS sanitizer, web_security_policy CORS/CSP3/COOP/COEP/CHIPS, "
            "tls13_trust_hsts RFC 8446 downgrade & RFC 6125 SAN wildcards, "
            "oopif_isolation PKU SiteInstance & postMessage exact-origin proofs)."
        ),
    ),
    FormalSuite(
        suite_id="chaos-plumbing-invariants",
        name="Wave 36-37 Live-Plumbing Chaos & Security Invariants",
        source_path="tests/formal_chaos_ota_invariants.rs",
        runner="rustc",
        description=(
            "Wave 36-37 live-plumbing security & reliability invariants "
            "(web_storage_store clear_site_data zero-recovery/AEAD tamper/PersistentStorage, "
            "webrtc_voice_bridge Hardware Collar mic shutter/Q15 saturation/queue purge, "
            "kaleidoscope_transport exhaustive SSRF & IPv4-mapped IPv6 blocking, "
            "webgpu_surface_bridge fence monotonicity/double-present/client quota, "
            "x9_wireguard_tunnel 64-bit anti-replay & ChaCha20+HMAC-SHA256-128 tamper refusal)."
        ),
    ),
    FormalSuite(
        suite_id="aarch64-supply-chain",
        name="Wave 37-38 AArch64 Hardware & Supply-Chain Security Invariants",
        source_path="tests/formal_aarch64_and_supply_chain.rs",
        runner="rustc",
        description=(
            "Wave 37-38 AArch64 hardware & supply-chain security invariants "
            "(paging_mmu strict W^X/automatic user PXN/non-canonical VA rejection, "
            "virtio_mmio descriptor-chain cycle/OOB index/spec 3.1.1 state machine, "
            "dtb_boot zero-panic truncated/corrupt/oversized FDT & depth-limit refusal, "
            "registry_mirror single-bit quarantine failover/SemVer cycle/AirGapBundle SHA-256, "
            "ota_delta_server monotonic anti-rollback/tampered chunk refusal/3-failure SlotA rollback)."
        ),
    ),
)


@dataclasses.dataclass
class SuiteResult:
    """Execution result for one formal verification proof suite."""

    suite_id: str
    name: str
    source_path: str
    runner: str
    command: str
    status: str  # "PASS" or "FAIL"
    passed: int
    failed: int
    ignored: int
    measured: int
    filtered_out: int
    duration_s: float
    compile_s: float
    exec_s: float
    returncode: int
    error: str = ""
    output_tail: str = ""


def parse_rust_test_output(output: str) -> Tuple[int, int, int, int, int, int, bool]:
    """Parse Rust libtest summary lines.

    Returns (matches, passed, failed, ignored, measured, filtered_out, any_failed_banner).
    """
    matches = 0
    passed = 0
    failed = 0
    ignored = 0
    measured = 0
    filtered_out = 0
    any_failed_banner = False

    for match in TEST_RESULT_RE.finditer(output):
        matches += 1
        outcome = match.group(1)
        if outcome != "ok":
            any_failed_banner = True
        passed += int(match.group(2))
        failed += int(match.group(3))
        ignored += int(match.group(4))
        measured += int(match.group(5))
        filtered_out += int(match.group(6))

    return matches, passed, failed, ignored, measured, filtered_out, any_failed_banner


def tail_lines(text: str, limit: int = OUTPUT_TAIL_LINES) -> str:
    lines = text.splitlines()
    if len(lines) <= limit:
        return text.strip()
    return "\n".join(lines[-limit:]).strip()


def git_metadata(root: Path) -> Tuple[str, str]:
    branch = "unknown"
    commit = "unknown"
    try:
        branch_proc = subprocess.run(
            ["git", "rev-parse", "--abbrev-ref", "HEAD"],
            cwd=root,
            capture_output=True,
            text=True,
            timeout=10,
        )
        if branch_proc.returncode == 0 and branch_proc.stdout.strip():
            branch = branch_proc.stdout.strip()
        commit_proc = subprocess.run(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=root,
            capture_output=True,
            text=True,
            timeout=10,
        )
        if commit_proc.returncode == 0 and commit_proc.stdout.strip():
            commit = commit_proc.stdout.strip()
    except (OSError, subprocess.SubprocessError):
        pass
    return branch, commit


def run_suite(
    suite: FormalSuite,
    root: Path,
    temp_dir: Path,
    timeout_s: float,
) -> SuiteResult:
    source_file = root / suite.source_path
    if not source_file.is_file():
        return SuiteResult(
            suite_id=suite.suite_id,
            name=suite.name,
            source_path=suite.source_path,
            runner=suite.runner,
            command=suite.command_display(),
            status="FAIL",
            passed=0,
            failed=0,
            ignored=0,
            measured=0,
            filtered_out=0,
            duration_s=0.0,
            compile_s=0.0,
            exec_s=0.0,
            returncode=2,
            error=f"missing source file: {suite.source_path}",
        )

    t0 = time.monotonic()
    compile_s = 0.0
    exec_s = 0.0

    if suite.runner == "rustc":
        bin_path = temp_dir / f"formal_{suite.suite_id.replace('-', '_')}"
        compile_cmd = [
            "rustc",
            "--edition=2021",
            "--test",
            str(source_file),
            "-o",
            str(bin_path),
        ]
        try:
            c0 = time.monotonic()
            compile_proc = subprocess.run(
                compile_cmd,
                cwd=root,
                capture_output=True,
                text=True,
                timeout=timeout_s,
            )
            compile_s = time.monotonic() - c0
        except subprocess.TimeoutExpired as exc:
            duration_s = time.monotonic() - t0
            return SuiteResult(
                suite_id=suite.suite_id,
                name=suite.name,
                source_path=suite.source_path,
                runner=suite.runner,
                command=suite.command_display(),
                status="FAIL",
                passed=0,
                failed=0,
                ignored=0,
                measured=0,
                filtered_out=0,
                duration_s=duration_s,
                compile_s=duration_s,
                exec_s=0.0,
                returncode=124,
                error=f"rustc compile timed out after {timeout_s:.0f}s",
                output_tail=tail_lines((exc.stdout or "") + "\n" + (exc.stderr or "")),
            )

        if compile_proc.returncode != 0:
            duration_s = time.monotonic() - t0
            combined = (compile_proc.stdout or "") + "\n" + (compile_proc.stderr or "")
            return SuiteResult(
                suite_id=suite.suite_id,
                name=suite.name,
                source_path=suite.source_path,
                runner=suite.runner,
                command=suite.command_display(),
                status="FAIL",
                passed=0,
                failed=0,
                ignored=0,
                measured=0,
                filtered_out=0,
                duration_s=duration_s,
                compile_s=compile_s,
                exec_s=0.0,
                returncode=compile_proc.returncode,
                error=f"rustc compile failed (exit {compile_proc.returncode})",
                output_tail=tail_lines(combined),
            )

        exec_cmd = [str(bin_path)]
    elif suite.runner == "cargo":
        exec_cmd = ["cargo", *suite.cargo_args]
    else:
        return SuiteResult(
            suite_id=suite.suite_id,
            name=suite.name,
            source_path=suite.source_path,
            runner=suite.runner,
            command=suite.command_display(),
            status="FAIL",
            passed=0,
            failed=0,
            ignored=0,
            measured=0,
            filtered_out=0,
            duration_s=0.0,
            compile_s=0.0,
            exec_s=0.0,
            returncode=2,
            error=f"unsupported runner: {suite.runner}",
        )

    try:
        e0 = time.monotonic()
        exec_proc = subprocess.run(
            exec_cmd,
            cwd=root,
            capture_output=True,
            text=True,
            timeout=timeout_s,
        )
        exec_s = time.monotonic() - e0
    except subprocess.TimeoutExpired as exc:
        duration_s = time.monotonic() - t0
        return SuiteResult(
            suite_id=suite.suite_id,
            name=suite.name,
            source_path=suite.source_path,
            runner=suite.runner,
            command=suite.command_display(),
            status="FAIL",
            passed=0,
            failed=0,
            ignored=0,
            measured=0,
            filtered_out=0,
            duration_s=duration_s,
            compile_s=compile_s,
            exec_s=duration_s - compile_s,
            returncode=124,
            error=f"test execution timed out after {timeout_s:.0f}s",
            output_tail=tail_lines((exc.stdout or "") + "\n" + (exc.stderr or "")),
        )

    duration_s = time.monotonic() - t0
    combined = (exec_proc.stdout or "") + "\n" + (exec_proc.stderr or "")
    matches, passed, failed, ignored, measured, filtered_out, any_failed_banner = (
        parse_rust_test_output(combined)
    )

    error = ""
    if exec_proc.returncode != 0:
        error = f"test runner exited with code {exec_proc.returncode}"
    elif matches == 0:
        error = "no libtest summary line found in output"
    elif any_failed_banner or failed > 0:
        error = f"{failed} proof(s) failed"
    elif passed == 0:
        error = "zero proofs executed/passed"

    status = "PASS" if not error else "FAIL"
    return SuiteResult(
        suite_id=suite.suite_id,
        name=suite.name,
        source_path=suite.source_path,
        runner=suite.runner,
        command=suite.command_display(),
        status=status,
        passed=passed,
        failed=failed,
        ignored=ignored,
        measured=measured,
        filtered_out=filtered_out,
        duration_s=duration_s,
        compile_s=compile_s,
        exec_s=exec_s,
        returncode=exec_proc.returncode,
        error=error,
        output_tail="" if status == "PASS" else tail_lines(combined),
    )


def render_markdown(
    results: Sequence[SuiteResult],
    total_duration_s: float,
    branch: str,
    commit: str,
    generated_at: str,
) -> str:
    suites_total = len(results)
    suites_passed = sum(1 for r in results if r.status == "PASS")
    suites_failed = suites_total - suites_passed
    total_passed = sum(r.passed for r in results)
    total_failed = sum(r.failed for r in results)
    total_ignored = sum(r.ignored for r in results)
    overall = "PASS" if suites_failed == 0 and suites_total > 0 else "FAIL"

    lines: List[str] = [
        "# SexOS Unified Formal Verification Proof Report",
        "",
        "> **Machine-generated by `scripts/run_formal_proofs.py`.**",
        "",
        f"- **Overall Gate:** **{overall}**",
        f"- **Git:** `{branch}` @ `{commit}`",
        f"- **Generated:** `{generated_at}`",
        f"- **Suites:** `{suites_passed}` / `{suites_total}` passed (`{suites_failed}` failed)",
        f"- **Proofs:** `{total_passed}` passed, `{total_failed}` failed, `{total_ignored}` ignored",
        f"- **Total Wall-Clock Duration:** `{total_duration_s:.2f}s`",
        "",
        "## Suite Results",
        "",
        "| Suite | Runner | Source | Status | Passed | Failed | Ignored | Duration (s) |",
        "| --- | --- | --- | --- | ---: | ---: | ---: | ---: |",
    ]

    for r in results:
        runner_label = "`rustc --edition=2021 --test`" if r.runner == "rustc" else "`cargo test`"
        lines.append(
            f"| `{r.suite_id}` | {runner_label} | `{r.source_path}` | **{r.status}** "
            f"| {r.passed} | {r.failed} | {r.ignored} | {r.duration_s:.2f} |"
        )

    lines.extend(
        [
            "",
            "## Verification Command",
            "",
            "```sh",
            "python3 scripts/run_formal_proofs.py --markdown-out docs/perf/FORMAL_PROOFS.md",
            "```",
            "",
        ]
    )

    failed_results = [r for r in results if r.status != "PASS"]
    if failed_results:
        lines.extend(["## Failures", ""])
        for r in failed_results:
            lines.append(f"### `{r.suite_id}` — {r.error}")
            lines.append("")
            if r.output_tail:
                lines.append("```text")
                lines.append(r.output_tail)
                lines.append("```")
                lines.append("")

    return "\n".join(lines)


def build_json_payload(
    results: Sequence[SuiteResult],
    total_duration_s: float,
    branch: str,
    commit: str,
    generated_at: str,
) -> Dict[str, Any]:
    suites_total = len(results)
    suites_passed = sum(1 for r in results if r.status == "PASS")
    suites_failed = suites_total - suites_passed
    return {
        "schema_version": SCHEMA_VERSION,
        "generated_at": generated_at,
        "git_branch": branch,
        "git_commit": commit,
        "overall_status": "PASS" if suites_failed == 0 and suites_total > 0 else "FAIL",
        "suites_total": suites_total,
        "suites_passed": suites_passed,
        "suites_failed": suites_failed,
        "proofs_passed": sum(r.passed for r in results),
        "proofs_failed": sum(r.failed for r in results),
        "proofs_ignored": sum(r.ignored for r in results),
        "total_duration_s": round(total_duration_s, 3),
        "suites": [dataclasses.asdict(r) for r in results],
    }


def parse_args(argv: Optional[Sequence[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Run all 12 SexOS formal verification proof suites."
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=DEFAULT_ROOT,
        help="Repository root directory (default: parent of scripts/).",
    )
    parser.add_argument(
        "--suite",
        action="append",
        dest="suites",
        default=[],
        help="Run only the specified suite ID (repeatable). Default: all 12 suites.",
    )
    parser.add_argument(
        "--markdown-out",
        type=Path,
        default=None,
        help="Write a Markdown summary report to this path.",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        default=None,
        help="Write a JSON summary report to this path.",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=DEFAULT_TIMEOUT_S,
        help=f"Per-suite timeout in seconds (default: {DEFAULT_TIMEOUT_S:.0f}).",
    )
    parser.add_argument(
        "--list",
        action="store_true",
        help="List all configured formal verification suites and exit.",
    )
    return parser.parse_args(argv)


def main(argv: Optional[Sequence[str]] = None) -> int:
    args = parse_args(argv)
    root = args.root.resolve()

    if args.list:
        for suite in FORMAL_SUITES:
            print(f"{suite.suite_id:24s} [{suite.runner:5s}] {suite.source_path}")
        return 0

    if args.suites:
        suite_map = {s.suite_id: s for s in FORMAL_SUITES}
        unknown = [sid for sid in args.suites if sid not in suite_map]
        if unknown:
            print(
                f"error: unknown suite id(s): {', '.join(unknown)}. "
                f"Valid IDs: {', '.join(suite_map.keys())}",
                file=sys.stderr,
            )
            return 2
        selected = tuple(suite_map[sid] for sid in dict.fromkeys(args.suites))
    else:
        selected = FORMAL_SUITES

    results: List[SuiteResult] = []
    overall_start = time.monotonic()

    print(f"Running {len(selected)} SexOS formal verification proof suites...")
    with tempfile.TemporaryDirectory(prefix="sexos-formal-proofs-") as tmp_name:
        temp_dir = Path(tmp_name)
        for idx, suite in enumerate(selected, start=1):
            result = run_suite(suite, root=root, temp_dir=temp_dir, timeout_s=args.timeout)
            results.append(result)
            detail = (
                f"{result.passed} passed, {result.failed} failed, {result.ignored} ignored"
                if result.status == "PASS" or (result.passed + result.failed > 0)
                else result.error
            )
            print(
                f"[{idx}/{len(selected)}] {result.suite_id:24s} "
                f"{result.status:4s}  {detail:36s} ({result.duration_s:.2f}s)"
            )
            if result.status != "PASS" and result.output_tail:
                print(result.output_tail, file=sys.stderr)

    total_duration_s = time.monotonic() - overall_start
    suites_passed = sum(1 for r in results if r.status == "PASS")
    suites_failed = len(results) - suites_passed
    total_passed = sum(r.passed for r in results)
    total_failed = sum(r.failed for r in results)
    total_ignored = sum(r.ignored for r in results)

    branch, commit = git_metadata(root)
    generated_at = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")

    print(
        f"\nFormal Gate Summary: {suites_passed}/{len(results)} suites PASS | "
        f"{total_passed} passed, {total_failed} failed, {total_ignored} ignored | "
        f"{total_duration_s:.2f}s"
    )

    if args.markdown_out is not None:
        md_path = args.markdown_out if args.markdown_out.is_absolute() else (root / args.markdown_out)
        md_path.parent.mkdir(parents=True, exist_ok=True)
        md_content = render_markdown(
            results=results,
            total_duration_s=total_duration_s,
            branch=branch,
            commit=commit,
            generated_at=generated_at,
        )
        md_path.write_text(md_content, encoding="utf-8")
        print(f"Wrote Markdown report: {md_path}")

    if args.json_out is not None:
        json_path = args.json_out if args.json_out.is_absolute() else (root / args.json_out)
        json_path.parent.mkdir(parents=True, exist_ok=True)
        payload = build_json_payload(
            results=results,
            total_duration_s=total_duration_s,
            branch=branch,
            commit=commit,
            generated_at=generated_at,
        )
        json_path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
        print(f"Wrote JSON report: {json_path}")

    return 0 if suites_failed == 0 and len(results) > 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
