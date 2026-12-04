#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Wave 29/39 Unified Performance Benchmark Aggregator for SexOS.

Compiles and runs all 7 release/optimized benchmark suites (`--nocapture`):
1. `display-and-ipc`       (`tests/bench_display_and_ipc.rs` via `rustc -O --edition=2021 --test`)
2. `kaleidoscope`          (`crates/sex-web/tests/bench_kaleidoscope.rs` via `cargo test --release`)
3. `storage-and-net`       (`tests/bench_storage_and_net.rs` via `rustc -O --edition=2021 --test`)
4. `studio`                (`apps/splicy/tests/bench_studio.rs` via `cargo test --release`)
5. `ui-layout`             (`crates/weft/tests/bench_ui_layout.rs` via `cargo test --release`)
6. `boot-dag`              (`tests/bench_boot_dag.rs` via `rustc -O --edition=2021 --test`)
7. `kaleidoscope-conquest` (`tests/bench_kaleidoscope_conquest.rs` via `rustc -O --edition=2021 --test`)

Captures stdout/stderr and per-suite timing, parses reported benchmark metric
lines (including `[bench_...]`, `[proof_...]`, `[BENCH ...]`, and `BENCH ...`
formats) plus Rust libtest pass/fail counts, checks overall pass status (7/7
suites PASS, 0 failures), and emits machine-readable JSON and executive
Markdown reports.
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
OUTPUT_TAIL_LINES = 40

TEST_RESULT_RE = re.compile(
    r"test result:\s+(ok|FAILED)\.\s+"
    r"(\d+)\s+passed;\s+"
    r"(\d+)\s+failed;\s+"
    r"(\d+)\s+ignored;\s+"
    r"(\d+)\s+measured;\s+"
    r"(\d+)\s+filtered out"
    r"(?:;\s+finished in\s+([0-9.]+)s)?"
)

# Metric extraction patterns (order matters: more specific first)
TAGGED_LINE_RE = re.compile(r"^\s*\[(bench_[^\]]+|proof_[^\]]+)\]\s*(.+)$")
BENCH_SECTION_RE = re.compile(r"^\s*\[BENCH\s+(\d+)\]\s*(.+?):?\s*$")
GENERIC_BENCH_RE = re.compile(r"^\s*BENCH(?:\s+|\s*[:|]\s*)(.+)$")

# Common numeric measurement patterns
US_UNIT_RE = re.compile(
    r"([0-9]+(?:\.[0-9]+)?)\s*(?:µs|us)/(frame|block|req|op|edit|project|dispatch|match|schedule|preset|full-5-preset-audit)"
)
NS_UNIT_RE = re.compile(
    r"([0-9]+(?:\.[0-9]+)?)\s*ns/(msg|req|frame|op|pkt|step|pair|schedule)"
)
MS_PER_FRAME_RE = re.compile(
    r"(optical_retime|planar_track|combined)=([0-9]+(?:\.[0-9]+)?)\s*ms/frame"
)
THROUGHPUT_RE = re.compile(
    r"([0-9]+(?:\.[0-9]+)?)\s*(M\s+(?:msgs|req|inst|pkts|evals|steps|schedules)/s|k\s+(?:frames|chunks|ops|dispatches)/s|MB/s|MiB/s)"
)
COMPRESSION_RATIO_RE = re.compile(r"([0-9]+(?:\.[0-9]+)?)x\b")
BOOT_SERIAL_RE = re.compile(r"serial=(\d+)\s*ms")
BOOT_CRITICAL_RE = re.compile(r"critical_path=(\d+)\s*ms")
BOOT_BARRIER_RE = re.compile(r"wave_barrier=(\d+)\s*ms")
BOOT_SPEEDUP_RE = re.compile(
    r"speedup=(\d+)%\s*\(([0-9.]+)%,\s*([0-9.]+)x"
)
BOOT_BUDGET_RE = re.compile(r"budget=<(\d+)\s*ms\s*\(headroom=(\d+)\s*ms\)")
BUDGET_PCT_RE = re.compile(
    r"([0-9]+(?:\.[0-9]+)?)%\s+of\s+(?:240Hz\s+)?([0-9]+(?:\.[0-9]+)?)\s*(?:µs|us)"
)


@dataclasses.dataclass(frozen=True)
class BenchmarkSuite:
    """Declarative specification for one SexOS benchmark suite."""

    suite_id: str
    name: str
    category: str
    source_path: str
    runner: str  # "rustc" or "cargo"
    cargo_args: Tuple[str, ...] = ()
    rustc_root_exports: Tuple[str, ...] = ()
    description: str = ""

    def command_display(self) -> str:
        if self.runner == "rustc":
            return (
                f"rustc -O --edition=2021 --test -D warnings {self.source_path} "
                f"&& <bin> --nocapture"
            )
        return "cargo " + " ".join(self.cargo_args)


BENCHMARK_SUITES: Tuple[BenchmarkSuite, ...] = (
    BenchmarkSuite(
        suite_id="display-and-ipc",
        name="SexDisplay Compositor, Silk ZC IPC & SexBell DSP",
        category="display-ipc-audio",
        source_path="tests/bench_display_and_ipc.rs",
        runner="rustc",
        rustc_root_exports=(
            "live_compositor::damage_regions",
            "live_compositor::liquid_glass",
            "live_compositor::wallpaper_accent",
        ),
        description="1080p LiveCompositor fast paths, ZcChannel 16-batch throughput, and SexBell 4-stream Q15 DSP pipeline latency.",
    ),
    BenchmarkSuite(
        suite_id="kaleidoscope",
        name="Kaleidoscope Web Engine",
        category="web-engine",
        source_path="crates/sex-web/tests/bench_kaleidoscope.rs",
        runner="cargo",
        cargo_args=(
            "test",
            "--release",
            "--locked",
            "-p",
            "sex-web",
            "--test",
            "bench_kaleidoscope",
            "--",
            "--nocapture",
        ),
        description="Privacy Shields/CNAME blocker, 240 Hz FrameScheduler, Fetch Streams/WebSocket, SXCH codec, FastVm IC/RegExp, and ShadowDom dispatch.",
    ),
    BenchmarkSuite(
        suite_id="storage-and-net",
        name="SexFiles Storage, SexNet WireGuard & X9 Fabric",
        category="storage-net-fabric",
        source_path="tests/bench_storage_and_net.rs",
        runner="rustc",
        description="SexFiles LZ4+ChaCha20-Poly1305+B+Tree I/O, SexNet QoS+WireGuard LPM+ReplayWindow, and X9Fabric delta-XOR+ADPCM session.",
    ),
    BenchmarkSuite(
        suite_id="studio",
        name="Creative Studio (Splicy Timeline, Optical Flow & Delivery)",
        category="creative-studio",
        source_path="apps/splicy/tests/bench_studio.rs",
        runner="cargo",
        cargo_args=(
            "test",
            "--release",
            "--locked",
            "--no-default-features",
            "-p",
            "splicy",
            "--test",
            "bench_studio",
            "--",
            "--nocapture",
        ),
        description="Magnetic ripple/roll edits, O(log N) Bezier keyframes, optical retime + planar motion track, and full studio delivery pipeline.",
    ),
    BenchmarkSuite(
        suite_id="ui-layout",
        name="Weft 240 Hz UI Layout, Springs, Editor & WCAG",
        category="ui-toolkit",
        source_path="crates/weft/tests/bench_ui_layout.rs",
        runner="cargo",
        cargo_args=(
            "test",
            "--release",
            "--locked",
            "-p",
            "weft",
            "--test",
            "bench_ui_layout",
            "--",
            "--nocapture",
        ),
        description="1,000-node zero-realloc LayoutArena, SpringAnimator closed-form ODE, 10-cursor CodeEditor + Rust/JS tokenizer, and WCAG AA/AAA audit.",
    ),
    BenchmarkSuite(
        suite_id="boot-dag",
        name="Parallel Boot DAG & Cold-Boot Budget",
        category="boot-system",
        source_path="tests/bench_boot_dag.rs",
        runner="rustc",
        description="SexOS parallel service boot DAG (<1,500 ms budget, wave speedup), cycle/degraded recovery proofs, and DAG dispatch overhead.",
    ),
    BenchmarkSuite(
        suite_id="kaleidoscope-conquest",
        name="Kaleidoscope Conquest (ES2024, JSON, WebCrypto, Flexbox, CSS4, GZIP, WGSL, Three.js)",
        category="web-engine-conquest",
        source_path="tests/bench_kaleidoscope_conquest.rs",
        runner="rustc",
        description="ES2024 component bundle parse, RFC 8259 JSON round-trip, AES-256-GCM WebCrypto, 200-item Flexbox, CSS4 math/selectors, RFC 1952 GZIP inflate, WGSL PBR shader parse, and 1,000-node Three.js frustum cull & sort.",
    ),
)


@dataclasses.dataclass
class BenchmarkMetric:
    """One parsed benchmark measurement extracted from suite stdout."""

    label: str
    value: float
    unit: str
    secondary: str = ""
    raw_line: str = ""

    def formatted(self) -> str:
        if self.value >= 100.0:
            val_str = f"{self.value:.2f}"
        elif self.value >= 10.0:
            val_str = f"{self.value:.2f}"
        elif self.value >= 1.0:
            val_str = f"{self.value:.3f}"
        else:
            val_str = f"{self.value:.4f}"
        base = f"{val_str} {self.unit}"
        if self.secondary:
            return f"{base} ({self.secondary})"
        return base


@dataclasses.dataclass
class SuiteResult:
    """Execution and parsing result for one benchmark suite."""

    suite_id: str
    name: str
    category: str
    source_path: str
    runner: str
    command: str
    status: str  # "PASS", "FAIL", or "DRY_RUN"
    passed: int
    failed: int
    ignored: int
    measured: int
    filtered_out: int
    duration_s: float
    compile_s: float
    exec_s: float
    returncode: int
    metrics: List[BenchmarkMetric] = dataclasses.field(default_factory=list)
    headline: str = ""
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

    for m in TEST_RESULT_RE.finditer(output):
        matches += 1
        banner = m.group(1)
        if banner != "ok":
            any_failed_banner = True
        passed += int(m.group(2))
        failed += int(m.group(3))
        ignored += int(m.group(4))
        measured += int(m.group(5))
        filtered_out += int(m.group(6))

    return matches, passed, failed, ignored, measured, filtered_out, any_failed_banner


def _extract_primary_measurement(body: str) -> Optional[Tuple[float, str, str]]:
    """Extract the most informative numeric metric from a benchmark line body."""
    # 1. Boot DAG cold-boot summary
    m_speedup = BOOT_SPEEDUP_RE.search(body)
    m_crit = BOOT_CRITICAL_RE.search(body)
    m_serial = BOOT_SERIAL_RE.search(body)
    if m_crit and m_speedup:
        crit_ms = float(m_crit.group(1))
        pct = m_speedup.group(2)
        factor = m_speedup.group(3)
        parts = [f"{pct}% / {factor}x speedup"]
        if m_serial:
            parts.append(f"serial {m_serial.group(1)} ms")
        m_budget = BOOT_BUDGET_RE.search(body)
        if m_budget:
            parts.append(f"headroom {m_budget.group(2)} ms")
        return crit_ms, "ms critical path", ", ".join(parts)

    # 2. Microseconds per op/frame/block/etc.
    m_us = US_UNIT_RE.search(body)
    m_tp = THROUGHPUT_RE.search(body)
    m_ns = NS_UNIT_RE.search(body)
    m_budget_pct = BUDGET_PCT_RE.search(body)

    if m_us:
        val = float(m_us.group(1))
        unit = f"µs/{m_us.group(2)}"
        extras: List[str] = []
        if m_tp:
            extras.append(f"{m_tp.group(1)} {m_tp.group(2)}")
        elif m_budget_pct:
            extras.append(f"{m_budget_pct.group(1)}% of {m_budget_pct.group(2)} µs budget")
        elif m_ns:
            extras.append(f"{m_ns.group(1)} ns/{m_ns.group(2)}")
        return val, unit, "; ".join(extras)

    # 3. Throughput (MB/s, M msgs/s, M inst/s, M steps/s, etc.)
    if m_tp:
        val = float(m_tp.group(1))
        unit = m_tp.group(2)
        extras = []
        if m_ns:
            extras.append(f"{m_ns.group(1)} ns/{m_ns.group(2)}")
        return val, unit, "; ".join(extras)

    # 4. Nanoseconds per op
    if m_ns:
        return float(m_ns.group(1)), f"ns/{m_ns.group(2)}", ""

    # 5. Compression ratio
    m_ratio = COMPRESSION_RATIO_RE.search(body)
    if m_ratio:
        return float(m_ratio.group(1)), "x compression", ""

    return None


def _extract_kv_bench_measurement(body: str) -> Optional[Tuple[str, float, str, str]]:
    """Parse `BENCH <name> key=value ...` lines (e.g. bench_kaleidoscope_conquest.rs)."""
    tokens = body.split()
    if len(tokens) < 2 or "=" in tokens[0]:
        return None
    label = tokens[0]
    kv: Dict[str, str] = {}
    for tok in tokens[1:]:
        if "=" in tok:
            k, v = tok.split("=", 1)
            kv[k.strip()] = v.strip()
    if not kv:
        return None

    # 1. Microsecond latency metrics (`us_per_<unit>`)
    for key, raw_val in kv.items():
        if key.startswith("us_per_"):
            suffix = key[len("us_per_"):]
            try:
                val = float(raw_val)
            except ValueError:
                continue
            extras: List[str] = []
            if "throughput_mb_s" in kv:
                extras.append(f"{kv['throughput_mb_s']} MB/s")
            if "pct_budget" in kv and "budget_240hz_us" in kv:
                extras.append(f"{kv['pct_budget']} of 240Hz {kv['budget_240hz_us']} µs budget")
            elif "pct_budget" in kv:
                extras.append(f"{kv['pct_budget']} of budget")
            if "ratio" in kv:
                extras.append(f"{kv['ratio']} ratio")
            if "structs" in kv and "bindings" in kv:
                extras.append(f"{kv['structs']} structs, {kv['bindings']} bindings")
            return label, val, f"µs/{suffix}", "; ".join(extras)

    # 2. Throughput in evals/sec (`evals_per_sec`)
    if "evals_per_sec" in kv:
        try:
            val = float(kv["evals_per_sec"])
        except ValueError:
            return None
        extras = []
        if "evals" in kv and "elapsed_ms" in kv:
            extras.append(f"{kv['evals']} evals in {kv['elapsed_ms']} ms")
        return label, val, "evals/s", "; ".join(extras)

    # 3. Throughput in MB/s (`throughput_mb_s`)
    if "throughput_mb_s" in kv:
        try:
            val = float(kv["throughput_mb_s"])
        except ValueError:
            return None
        return label, val, "MB/s", ""

    return None


def parse_benchmark_metrics(suite_id: str, output: str) -> List[BenchmarkMetric]:
    """Parse structured benchmark metrics from a suite's `--nocapture` stdout."""
    metrics: List[BenchmarkMetric] = []
    current_bench_section = ""

    for raw_line in output.splitlines():
        line = raw_line.strip()
        if not line:
            continue

        # Multi-line `[BENCH N] SectionName` headers (bench_storage_and_net.rs)
        m_sec = BENCH_SECTION_RE.match(line)
        if m_sec:
            current_bench_section = m_sec.group(2).split("(")[0].strip()
            continue

        # Indented sub-lines under `[BENCH N]`
        if current_bench_section and raw_line.startswith("  "):
            if ":" in line:
                sub_label, sub_body = line.split(":", 1)
                sub_label = " ".join(sub_label.split())
                sub_body = sub_body.strip()
                if sub_label.lower() in {"counters", "breakdown"}:
                    continue
                extracted = _extract_primary_measurement(sub_body)
                if extracted is not None:
                    val, unit, secondary = extracted
                    metrics.append(
                        BenchmarkMetric(
                            label=f"{current_bench_section}: {sub_label}",
                            value=val,
                            unit=unit,
                            secondary=secondary,
                            raw_line=line,
                        )
                    )
            continue

        # Reset section if a non-indented non-section line arrives
        if not raw_line.startswith("  "):
            current_bench_section = ""

        # Tagged `[bench_...]` or `[proof_...]` lines
        m_tag = TAGGED_LINE_RE.match(line)
        if m_tag:
            tag = m_tag.group(1)
            body = m_tag.group(2).strip()

            # Special handling for multi-metric studio lines
            if tag == "bench_splicy_timeline_and_keyframes":
                m_us = US_UNIT_RE.search(body)
                if m_us:
                    metrics.append(
                        BenchmarkMetric(
                            label="Splicy magnetic ripple/roll edits",
                            value=float(m_us.group(1)),
                            unit=f"µs/{m_us.group(2)}",
                            raw_line=line,
                        )
                    )
                m_tp = THROUGHPUT_RE.search(body)
                if m_tp:
                    metrics.append(
                        BenchmarkMetric(
                            label="Splicy Bezier keyframe evals",
                            value=float(m_tp.group(1)),
                            unit=m_tp.group(2),
                            raw_line=line,
                        )
                    )
                continue

            if tag == "bench_splicy_optical_retime_and_motion_track":
                found_any = False
                for m_ms in MS_PER_FRAME_RE.finditer(body):
                    found_any = True
                    key_name = m_ms.group(1).replace("_", " ")
                    metrics.append(
                        BenchmarkMetric(
                            label=f"Splicy {key_name}",
                            value=float(m_ms.group(2)),
                            unit="ms/frame",
                            raw_line=line,
                        )
                    )
                if found_any:
                    continue

            # Derive a clean sub-label if the body has a `<label>: <rest>` prefix
            label = tag
            if ":" in body:
                prefix, rest = body.split(":", 1)
                prefix_clean = " ".join(prefix.split())
                if len(prefix_clean) <= 64 and "=" not in prefix_clean:
                    label = f"{tag} / {prefix_clean}"
                    body_for_parse = rest
                else:
                    body_for_parse = body
            else:
                body_for_parse = body

            extracted = _extract_primary_measurement(body_for_parse)
            if extracted is not None:
                val, unit, secondary = extracted
                metrics.append(
                    BenchmarkMetric(
                        label=label,
                        value=val,
                        unit=unit,
                        secondary=secondary,
                        raw_line=line,
                    )
                )
            elif tag.startswith("proof_"):
                metrics.append(
                    BenchmarkMetric(
                        label=tag,
                        value=1.0,
                        unit="PASS",
                        secondary=body[:96],
                        raw_line=line,
                    )
                )
            continue

        # Generic `BENCH ...` lines (colon-delimited or `BENCH <name> k=v ...`)
        m_gen = GENERIC_BENCH_RE.match(line)
        if m_gen:
            body = m_gen.group(1).strip()
            label = f"{suite_id} bench"
            body_for_parse = body
            if ":" in body:
                prefix, rest = body.split(":", 1)
                label = " ".join(prefix.split())
                body_for_parse = rest.strip()
                extracted = _extract_primary_measurement(body_for_parse)
            else:
                kv_parsed = _extract_kv_bench_measurement(body)
                if kv_parsed is not None:
                    label, val, unit, secondary = kv_parsed
                    metrics.append(
                        BenchmarkMetric(
                            label=label,
                            value=val,
                            unit=unit,
                            secondary=secondary,
                            raw_line=line,
                        )
                    )
                    continue
                extracted = _extract_primary_measurement(body_for_parse)
            if extracted is not None:
                val, unit, secondary = extracted
                metrics.append(
                    BenchmarkMetric(
                        label=label,
                        value=val,
                        unit=unit,
                        secondary=secondary,
                        raw_line=line,
                    )
                )

    return metrics


def summarize_suite_headline(suite_id: str, metrics: Sequence[BenchmarkMetric]) -> str:
    """Build a concise one-line executive summary of key metrics for a suite."""
    if not metrics:
        return "No metric lines parsed"
    picked = metrics[:3]
    parts = []
    for m in picked:
        short_label = m.label.split(" / ")[-1].strip()
        if len(short_label) > 36:
            short_label = short_label[:33] + "..."
        parts.append(f"{short_label}: {m.formatted()}")
    return "; ".join(parts)


def _tail_lines(text: str, max_lines: int = OUTPUT_TAIL_LINES) -> str:
    lines = text.splitlines()
    if len(lines) <= max_lines:
        return text.strip()
    return "\n".join(lines[-max_lines:]).strip()


def run_suite(
    suite: BenchmarkSuite,
    root: Path,
    timeout_s: float = DEFAULT_TIMEOUT_S,
    dry_run: bool = False,
) -> SuiteResult:
    """Compile and execute one benchmark suite in release/optimized mode."""
    source_abs = root / suite.source_path
    cmd_display = suite.command_display()

    if not source_abs.is_file():
        return SuiteResult(
            suite_id=suite.suite_id,
            name=suite.name,
            category=suite.category,
            source_path=suite.source_path,
            runner=suite.runner,
            command=cmd_display,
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
            error=f"Source file not found: {suite.source_path}",
        )

    if dry_run:
        return SuiteResult(
            suite_id=suite.suite_id,
            name=suite.name,
            category=suite.category,
            source_path=suite.source_path,
            runner=suite.runner,
            command=cmd_display,
            status="DRY_RUN",
            passed=0,
            failed=0,
            ignored=0,
            measured=0,
            filtered_out=0,
            duration_s=0.0,
            compile_s=0.0,
            exec_s=0.0,
            returncode=0,
            headline="dry-run (not executed)",
        )

    if suite.runner == "rustc":
        return _run_rustc_suite(suite, root, timeout_s)
    if suite.runner == "cargo":
        return _run_cargo_suite(suite, root, timeout_s)
    raise ValueError(f"Unsupported runner: {suite.runner}")


def _run_rustc_suite(
    suite: BenchmarkSuite,
    root: Path,
    timeout_s: float,
) -> SuiteResult:
    cmd_display = suite.command_display()
    t_total = time.monotonic()

    with tempfile.TemporaryDirectory(prefix=f"sexos_w29_{suite.suite_id}_") as tmpdir:
        out_bin = Path(tmpdir) / f"bench_{suite.suite_id.replace('-', '_')}"
        compile_target = suite.source_path
        if suite.rustc_root_exports:
            source_abs = (root / suite.source_path).resolve()
            harness_lines = [
                "extern crate alloc;",
                f'#[path = "{source_abs.as_posix()}"]',
                "mod bench_suite;",
            ]
            for export in suite.rustc_root_exports:
                harness_lines.append(f"pub use bench_suite::{export};")
            harness_path = Path(tmpdir) / f"harness_{suite.suite_id.replace('-', '_')}.rs"
            harness_path.write_text("\n".join(harness_lines) + "\n", encoding="utf-8")
            compile_target = str(harness_path)
        compile_cmd = [
            "rustc",
            "-O",
            "--edition=2021",
            "--test",
            "-D",
            "warnings",
            compile_target,
            "-o",
            str(out_bin),
        ]

        t_compile = time.monotonic()
        try:
            comp = subprocess.run(
                compile_cmd,
                cwd=str(root),
                capture_output=True,
                text=True,
                timeout=timeout_s,
                check=False,
            )
        except subprocess.TimeoutExpired as exc:
            return SuiteResult(
                suite_id=suite.suite_id,
                name=suite.name,
                category=suite.category,
                source_path=suite.source_path,
                runner=suite.runner,
                command=cmd_display,
                status="FAIL",
                passed=0,
                failed=0,
                ignored=0,
                measured=0,
                filtered_out=0,
                duration_s=round(time.monotonic() - t_total, 4),
                compile_s=round(time.monotonic() - t_compile, 4),
                exec_s=0.0,
                returncode=124,
                error=f"rustc compile timed out after {timeout_s}s",
                output_tail=_tail_lines((exc.stdout or "") + "\n" + (exc.stderr or "")),
            )

        compile_s = time.monotonic() - t_compile
        if comp.returncode != 0:
            combined = (comp.stdout or "") + "\n" + (comp.stderr or "")
            return SuiteResult(
                suite_id=suite.suite_id,
                name=suite.name,
                category=suite.category,
                source_path=suite.source_path,
                runner=suite.runner,
                command=cmd_display,
                status="FAIL",
                passed=0,
                failed=0,
                ignored=0,
                measured=0,
                filtered_out=0,
                duration_s=round(time.monotonic() - t_total, 4),
                compile_s=round(compile_s, 4),
                exec_s=0.0,
                returncode=comp.returncode,
                error=f"rustc compile failed (exit {comp.returncode})",
                output_tail=_tail_lines(combined),
            )

        t_exec = time.monotonic()
        try:
            run = subprocess.run(
                [str(out_bin), "--nocapture"],
                cwd=str(root),
                capture_output=True,
                text=True,
                timeout=timeout_s,
                check=False,
            )
        except subprocess.TimeoutExpired as exc:
            return SuiteResult(
                suite_id=suite.suite_id,
                name=suite.name,
                category=suite.category,
                source_path=suite.source_path,
                runner=suite.runner,
                command=cmd_display,
                status="FAIL",
                passed=0,
                failed=0,
                ignored=0,
                measured=0,
                filtered_out=0,
                duration_s=round(time.monotonic() - t_total, 4),
                compile_s=round(compile_s, 4),
                exec_s=round(time.monotonic() - t_exec, 4),
                returncode=124,
                error=f"benchmark binary timed out after {timeout_s}s",
                output_tail=_tail_lines((exc.stdout or "") + "\n" + (exc.stderr or "")),
            )

        exec_s = time.monotonic() - t_exec
        combined = (run.stdout or "") + "\n" + (run.stderr or "")
        return build_suite_result_from_output(
            suite=suite,
            output=combined,
            returncode=run.returncode,
            duration_s=time.monotonic() - t_total,
            compile_s=compile_s,
            exec_s=exec_s,
        )


def _run_cargo_suite(
    suite: BenchmarkSuite,
    root: Path,
    timeout_s: float,
) -> SuiteResult:
    cmd_display = suite.command_display()
    t_total = time.monotonic()

    try:
        run = subprocess.run(
            ["cargo", *suite.cargo_args],
            cwd=str(root),
            capture_output=True,
            text=True,
            timeout=timeout_s,
            check=False,
        )
    except subprocess.TimeoutExpired as exc:
        return SuiteResult(
            suite_id=suite.suite_id,
            name=suite.name,
            category=suite.category,
            source_path=suite.source_path,
            runner=suite.runner,
            command=cmd_display,
            status="FAIL",
            passed=0,
            failed=0,
            ignored=0,
            measured=0,
            filtered_out=0,
            duration_s=round(time.monotonic() - t_total, 4),
            compile_s=0.0,
            exec_s=0.0,
            returncode=124,
            error=f"cargo test timed out after {timeout_s}s",
            output_tail=_tail_lines((exc.stdout or "") + "\n" + (exc.stderr or "")),
        )

    duration_s = time.monotonic() - t_total
    combined = (run.stdout or "") + "\n" + (run.stderr or "")
    return build_suite_result_from_output(
        suite=suite,
        output=combined,
        returncode=run.returncode,
        duration_s=duration_s,
        compile_s=0.0,
        exec_s=duration_s,
    )


def build_suite_result_from_output(
    suite: BenchmarkSuite,
    output: str,
    returncode: int = 0,
    duration_s: float = 0.0,
    compile_s: float = 0.0,
    exec_s: float = 0.0,
) -> SuiteResult:
    """Parse stdout/stderr from a benchmark suite into a structured SuiteResult."""
    matches, passed, failed, ignored, measured, filtered_out, any_failed = (
        parse_rust_test_output(output)
    )
    metrics = parse_benchmark_metrics(suite.suite_id, output)
    headline = summarize_suite_headline(suite.suite_id, metrics)

    ok = (
        returncode == 0
        and matches > 0
        and passed > 0
        and failed == 0
        and not any_failed
    )
    error = ""
    if not ok:
        if returncode != 0:
            error = f"exited with code {returncode}"
        elif matches == 0:
            error = "no Rust test result summary found in output"
        elif failed > 0 or any_failed:
            error = f"{failed} benchmark test(s) failed"
        elif passed == 0:
            error = "zero benchmark tests executed"

    return SuiteResult(
        suite_id=suite.suite_id,
        name=suite.name,
        category=suite.category,
        source_path=suite.source_path,
        runner=suite.runner,
        command=suite.command_display(),
        status="PASS" if ok else "FAIL",
        passed=passed,
        failed=failed,
        ignored=ignored,
        measured=measured,
        filtered_out=filtered_out,
        duration_s=round(duration_s, 4),
        compile_s=round(compile_s, 4),
        exec_s=round(exec_s, 4),
        returncode=returncode,
        metrics=metrics,
        headline=headline,
        error=error,
        output_tail=_tail_lines(output),
    )


def _git_metadata(root: Path) -> Tuple[str, str]:
    branch = "unknown"
    commit = "unknown"
    try:
        b = subprocess.run(
            ["git", "rev-parse", "--abbrev-ref", "HEAD"],
            cwd=str(root),
            capture_output=True,
            text=True,
            timeout=5,
            check=False,
        )
        if b.returncode == 0 and b.stdout.strip():
            branch = b.stdout.strip()
        c = subprocess.run(
            ["git", "rev-parse", "--short=9", "HEAD"],
            cwd=str(root),
            capture_output=True,
            text=True,
            timeout=5,
            check=False,
        )
        if c.returncode == 0 and c.stdout.strip():
            commit = c.stdout.strip()
    except OSError:
        pass
    return branch, commit


def aggregate_report(
    results: Sequence[SuiteResult],
    root: Path,
    mode: str = "release",
    generated_at: Optional[str] = None,
) -> Dict[str, Any]:
    """Aggregate per-suite benchmark results into the Wave 29 JSON schema."""
    branch, commit = _git_metadata(root)
    ts = generated_at or datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")

    suites_total = len(results)
    suites_passed = sum(1 for r in results if r.status == "PASS")
    suites_failed = sum(1 for r in results if r.status == "FAIL")
    suites_dry_run = sum(1 for r in results if r.status == "DRY_RUN")

    tests_passed = sum(r.passed for r in results)
    tests_failed = sum(r.failed for r in results)
    tests_ignored = sum(r.ignored for r in results)
    total_metrics = sum(len(r.metrics) for r in results)
    total_duration_s = round(sum(r.duration_s for r in results), 4)

    if mode == "dry-run":
        overall_status = "DRY_RUN" if suites_failed == 0 else "FAIL"
    else:
        overall_status = (
            "PASS"
            if suites_total > 0 and suites_passed == suites_total and suites_failed == 0 and tests_failed == 0
            else "FAIL"
        )

    return {
        "schema_version": SCHEMA_VERSION,
        "wave": "W29",
        "mode": mode,
        "overall_status": overall_status,
        "generated_at": ts,
        "git_branch": branch,
        "git_commit": commit,
        "summary": {
            "suites_total": suites_total,
            "suites_passed": suites_passed,
            "suites_failed": suites_failed,
            "suites_dry_run": suites_dry_run,
            "tests_passed": tests_passed,
            "tests_failed": tests_failed,
            "tests_ignored": tests_ignored,
            "metrics_parsed": total_metrics,
            "total_duration_s": total_duration_s,
        },
        "suites": [
            {
                "suite_id": r.suite_id,
                "name": r.name,
                "category": r.category,
                "source_path": r.source_path,
                "runner": r.runner,
                "command": r.command,
                "status": r.status,
                "passed": r.passed,
                "failed": r.failed,
                "ignored": r.ignored,
                "measured": r.measured,
                "filtered_out": r.filtered_out,
                "duration_s": r.duration_s,
                "compile_s": r.compile_s,
                "exec_s": r.exec_s,
                "returncode": r.returncode,
                "headline": r.headline,
                "error": r.error,
                "metrics": [dataclasses.asdict(m) for m in r.metrics],
            }
            for r in results
        ],
    }


def render_markdown(report: Dict[str, Any]) -> str:
    """Render the Wave 29 benchmark report as clean GitHub-flavored Markdown."""
    s = report["summary"]
    lines: List[str] = [
        "# SexOS Wave 29 Unified Performance Benchmark Report",
        "",
        "> **Machine-generated by `scripts/run_wave29_benchmarks.py`.**",
        "",
        f"- **Overall Gate:** **{report['overall_status']}**",
        f"- **Mode:** `{report['mode']}`",
        f"- **Git:** `{report['git_branch']}` @ `{report['git_commit']}`",
        f"- **Generated:** `{report['generated_at']}`",
        f"- **Suites:** `{s['suites_passed']}` / `{s['suites_total']}` passed (`{s['suites_failed']}` failed)",
        f"- **Benchmark Tests:** `{s['tests_passed']}` passed, `{s['tests_failed']}` failed, `{s['tests_ignored']}` ignored",
        f"- **Parsed Metrics:** `{s['metrics_parsed']}`",
        f"- **Total Wall-Clock Duration:** `{s['total_duration_s']:.2f}s`",
        "",
        "## Executive Summary",
        "",
        "| Suite | Runner | Source | Status | Tests | Duration (s) | Key Measured Results |",
        "| --- | --- | --- | --- | ---: | ---: | --- |",
    ]

    for suite in report["suites"]:
        runner_label = (
            "`rustc -O --test`"
            if suite["runner"] == "rustc"
            else "`cargo test --release`"
        )
        headline = (suite.get("headline") or "").replace("|", "\\|")
        tests_str = f"{suite['passed']}/{suite['passed'] + suite['failed']}"
        lines.append(
            f"| `{suite['suite_id']}` | {runner_label} | `{suite['source_path']}` "
            f"| **{suite['status']}** | {tests_str} | {suite['duration_s']:.2f} | {headline} |"
        )

    lines.extend(["", "## Detailed Per-Suite Metrics", ""])

    for suite in report["suites"]:
        lines.append(f"### `{suite['suite_id']}` — {suite['name']}")
        lines.append("")
        lines.append(
            f"- **Source:** `{suite['source_path']}` | **Status:** **{suite['status']}** "
            f"| **Passed:** `{suite['passed']}` | **Failed:** `{suite['failed']}` "
            f"| **Duration:** `{suite['duration_s']:.2f}s`"
        )
        if suite.get("error"):
            lines.append(f"- **Error:** `{suite['error']}`")
        metrics = suite.get("metrics") or []
        if metrics:
            lines.append("")
            lines.append("| Metric | Measured Value | Unit | Notes |")
            lines.append("| --- | ---: | --- | --- |")
            for m in metrics:
                val = m["value"]
                val_str = f"{val:.2f}" if val >= 10.0 else (f"{val:.3f}" if val >= 1.0 else f"{val:.4f}")
                sec = str(m.get("secondary", "")).replace("|", "\\|")
                lbl = str(m["label"]).replace("|", "\\|")
                lines.append(f"| {lbl} | `{val_str}` | `{m['unit']}` | {sec} |")
        else:
            lines.append("")
            lines.append("_No individual metric rows recorded._")
        lines.append("")

    lines.extend(
        [
            "## Verification Command",
            "",
            "```sh",
            "python3 scripts/run_wave29_benchmarks.py --json-out docs/perf/benchmarks_w29.json --markdown-out docs/perf/BENCHMARKS_W29.md",
            "```",
            "",
        ]
    )
    return "\n".join(lines)


def load_parse_only_outputs(parse_only_path: Path) -> Dict[str, str]:
    """Load captured stdout logs for `--parse-only` mode.

    Accepts either:
    - A JSON file mapping `suite_id -> stdout string`
    - A directory containing `<suite_id>.log` or `<suite_id>.txt` files
    """
    if parse_only_path.is_file():
        data = json.loads(parse_only_path.read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            raise ValueError("--parse-only JSON must be an object mapping suite_id -> stdout")
        return {str(k): str(v) for k, v in data.items()}
    if parse_only_path.is_dir():
        outputs: Dict[str, str] = {}
        for suite in BENCHMARK_SUITES:
            for ext in (".log", ".txt"):
                candidate = parse_only_path / f"{suite.suite_id}{ext}"
                if candidate.is_file():
                    outputs[suite.suite_id] = candidate.read_text(encoding="utf-8")
                    break
        return outputs
    raise FileNotFoundError(f"--parse-only path not found: {parse_only_path}")


def select_suites(suite_filters: Optional[Sequence[str]]) -> List[BenchmarkSuite]:
    """Return the ordered list of benchmark suites matching optional ID filters."""
    if not suite_filters:
        return list(BENCHMARK_SUITES)
    wanted = set(suite_filters)
    known = {s.suite_id for s in BENCHMARK_SUITES}
    unknown = sorted(wanted - known)
    if unknown:
        raise ValueError(
            f"Unknown suite id(s): {', '.join(unknown)}. Valid: {', '.join(sorted(known))}"
        )
    return [s for s in BENCHMARK_SUITES if s.suite_id in wanted]


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Run and aggregate all 7 SexOS release benchmark suites."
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
        help="Run only the specified suite_id (repeatable).",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=DEFAULT_TIMEOUT_S,
        help=f"Per-suite timeout in seconds (default: {DEFAULT_TIMEOUT_S}).",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Verify all suite source files exist without compiling or executing.",
    )
    parser.add_argument(
        "--parse-only",
        type=Path,
        default=None,
        help="Parse pre-captured suite stdout from a JSON mapping or log directory without executing.",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        default=None,
        help="Write aggregated JSON benchmark report to this path.",
    )
    parser.add_argument(
        "--markdown-out",
        type=Path,
        default=None,
        help="Write executive Markdown benchmark report to this path.",
    )
    return parser


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)
    root = args.root.resolve()

    try:
        selected = select_suites(args.suites)
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    results: List[SuiteResult] = []
    if args.parse_only is not None:
        mode = "parse-only"
        captured = load_parse_only_outputs(args.parse_only)
        for suite in selected:
            out = captured.get(suite.suite_id, "")
            rc = 0 if suite.suite_id in captured else 1
            results.append(build_suite_result_from_output(suite, out, returncode=rc))
    else:
        mode = "dry-run" if args.dry_run else "release"
        for suite in selected:
            res = run_suite(
                suite=suite,
                root=root,
                timeout_s=args.timeout,
                dry_run=args.dry_run,
            )
            results.append(res)
            print(
                f"[{res.status}] {res.suite_id} ({res.passed} passed, {res.failed} failed, "
                f"{len(res.metrics)} metrics, {res.duration_s:.2f}s)"
            )

    report = aggregate_report(results, root=root, mode=mode)

    if args.json_out is not None:
        json_path = args.json_out if args.json_out.is_absolute() else (root / args.json_out)
        json_path.parent.mkdir(parents=True, exist_ok=True)
        json_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if args.markdown_out is not None:
        md_path = args.markdown_out if args.markdown_out.is_absolute() else (root / args.markdown_out)
        md_path.parent.mkdir(parents=True, exist_ok=True)
        md_path.write_text(render_markdown(report), encoding="utf-8")

    if mode == "dry-run":
        return 0 if report["overall_status"] == "DRY_RUN" else 1
    return 0 if report["overall_status"] == "PASS" else 1


if __name__ == "__main__":
    sys.exit(main())
