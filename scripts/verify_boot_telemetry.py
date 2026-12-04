#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""SexOS Parallel Boot DAG & Live Serial Boot Telemetry Verifier.

Parses SexOS boot organ telemetry events from serial console logs
(`[boot] organ=<name> start_ms=<n> ready_ms=<m> deps=<a,b>`) or JSON/NDJSON
records, validates DAG acyclicity via Kahn's algorithm with exact cycle
pinpointing, verifies dependency readiness ordering (every organ starts only
after all dependencies are ready), computes critical-path cold-boot duration
versus serial sum and speedup ratio, enforces the `< 1,500 ms` 1.0 GA cold-boot
budget, detects `SELF_WAIT` / deadlock / stall markers, and renders a Markdown
Boot Timeline + ASCII Gantt chart.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass, field
import json
from pathlib import Path
import re
import sys
from typing import Any, Dict, List, Optional, Sequence, Set, Tuple

COLD_BOOT_BUDGET_MS: int = 1_500

# Canonical 13-organ SexOS cold-boot DAG aligned with tests/bench_boot_dag.rs.
CANONICAL_13_ORGAN_SPEC: Tuple[Tuple[str, int, int, Tuple[str, ...]], ...] = (
    ("kernel", 0, 220, ()),
    ("collar", 220, 300, ("kernel",)),
    ("sexacpi", 300, 420, ("collar",)),
    ("sexdrive", 300, 490, ("collar",)),
    ("sexdisplay", 300, 540, ("collar",)),
    ("sexinput", 300, 385, ("collar",)),
    ("sexbell", 300, 410, ("collar",)),
    ("sexnet", 300, 560, ("collar",)),
    ("sexusb", 300, 470, ("collar",)),
    ("sexfiles", 490, 640, ("collar", "sexdrive")),
    ("cufflinks", 560, 700, ("collar", "sexnet", "sexusb")),
    ("sexprint", 560, 690, ("collar", "sexusb", "sexnet")),
    ("silk-shell", 640, 850, ("collar", "sexdisplay", "sexinput", "sexfiles")),
)

_BOOT_LINE_RE = re.compile(r"\[boot\]\s+(?P<body>.+)$")
_KV_RE = re.compile(r"([A-Za-z_][A-Za-z0-9_-]*)=([^\s]*)")

# Patterns that indicate a self-wait stall, deadlock, panic, or boot hang in
# live serial telemetry. Note: benign `[boot.self_wait.sealed]` and normal
# `[scheduler.self_wait.park]` lines are lowercase and do not trigger these.
_STALL_MARKER_PATTERNS: Tuple[Tuple[str, re.Pattern[str]], ...] = (
    ("SELF_WAIT", re.compile(r"\bSELF_WAIT(?:_[A-Z0-9_]+)?\b")),
    ("BOOT_SELF_WAIT_AUTHORITY", re.compile(r"\bBOOT_SELF_WAIT_AUTHORITY\b")),
    ("DEADLOCK", re.compile(r"\bdeadlock\b", re.IGNORECASE)),
    ("BOOT_STALL", re.compile(r"\b(?:BOOT_STALL|STALL_DETECTED|ORGAN_HANG|WATCHDOG_TIMEOUT)\b", re.IGNORECASE)),
    ("SELF_WAIT_STALL", re.compile(r"\[(?:boot|scheduler|self_wait)\.(?:stall|deadlock|self_wait\.stall|self_wait\.timeout)\]", re.IGNORECASE)),
    ("KERNEL_PANIC", re.compile(r"\bKERNEL\s+PANIC\b", re.IGNORECASE)),
)


@dataclass(frozen=True)
class OrganEvent:
    """Single observed boot organ telemetry record."""

    organ: str
    start_ms: int
    ready_ms: int
    deps: Tuple[str, ...] = ()
    line_no: Optional[int] = None

    @property
    def duration_ms(self) -> int:
        return self.ready_ms - self.start_ms


@dataclass(frozen=True)
class DependencyViolation:
    """Recorded when an organ starts before a dependency becomes ready."""

    organ: str
    dep: str
    organ_start_ms: int
    dep_ready_ms: int

    @property
    def early_by_ms(self) -> int:
        return self.dep_ready_ms - self.organ_start_ms


@dataclass(frozen=True)
class StallMarker:
    """Detected self-wait, deadlock, panic, or boot-stall marker in serial logs."""

    kind: str
    line_no: int
    line: str


@dataclass
class BootTelemetryReport:
    """Complete verification report for a SexOS boot telemetry capture."""

    ok: bool
    budget_ms: int
    organs: Dict[str, OrganEvent]
    waves: List[List[str]] = field(default_factory=list)
    organ_wave: Dict[str, int] = field(default_factory=dict)
    critical_path: List[str] = field(default_factory=list)
    critical_path_ms: int = 0
    total_boot_ms: int = 0
    boot_start_ms: int = 0
    serial_sum_ms: int = 0
    speedup_ratio: float = 1.0
    speedup_pct: float = 0.0
    max_parallelism: int = 0
    budget_ok: bool = False
    headroom_ms: int = 0
    cycles: List[List[str]] = field(default_factory=list)
    missing_deps: List[Tuple[str, str]] = field(default_factory=list)
    dependency_violations: List[DependencyViolation] = field(default_factory=list)
    stall_markers: List[StallMarker] = field(default_factory=list)
    errors: List[str] = field(default_factory=list)

    def to_dict(self) -> Dict[str, Any]:
        return {
            "ok": self.ok,
            "budget_ms": self.budget_ms,
            "organ_count": len(self.organs),
            "wave_count": len(self.waves),
            "max_parallelism": self.max_parallelism,
            "boot_start_ms": self.boot_start_ms,
            "total_boot_ms": self.total_boot_ms,
            "critical_path_ms": self.critical_path_ms,
            "critical_path": list(self.critical_path),
            "serial_sum_ms": self.serial_sum_ms,
            "speedup_ratio": round(self.speedup_ratio, 4),
            "speedup_pct": round(self.speedup_pct, 2),
            "budget_ok": self.budget_ok,
            "headroom_ms": self.headroom_ms,
            "waves": [list(w) for w in self.waves],
            "cycles": [list(c) for c in self.cycles],
            "missing_deps": [
                {"organ": o, "dep": d} for o, d in self.missing_deps
            ],
            "dependency_violations": [
                {
                    "organ": v.organ,
                    "dep": v.dep,
                    "organ_start_ms": v.organ_start_ms,
                    "dep_ready_ms": v.dep_ready_ms,
                    "early_by_ms": v.early_by_ms,
                }
                for v in self.dependency_violations
            ],
            "stall_markers": [
                {"kind": s.kind, "line_no": s.line_no, "line": s.line}
                for s in self.stall_markers
            ],
            "errors": list(self.errors),
        }


def canonical_13_organ_log() -> str:
    """Return a nominal 13-organ SexOS serial boot telemetry log (850 ms)."""
    lines: List[str] = []
    for organ, start_ms, ready_ms, deps in CANONICAL_13_ORGAN_SPEC:
        deps_str = ",".join(deps) if deps else "none"
        lines.append(
            f"[boot] organ={organ} start_ms={start_ms} ready_ms={ready_ms} deps={deps_str}"
        )
    return "\n".join(lines) + "\n"


def _parse_deps_value(raw: Any) -> Tuple[str, ...]:
    if raw is None:
        return ()
    if isinstance(raw, (list, tuple)):
        out: List[str] = []
        for item in raw:
            name = str(item).strip()
            if name and name.lower() not in ("none", "-", "null"):
                if name not in out:
                    out.append(name)
        return tuple(out)
    text = str(raw).strip()
    if not text or text.lower() in ("none", "-", "null", "[]"):
        return ()
    out = []
    for part in text.split(","):
        name = part.strip()
        if name and name.lower() not in ("none", "-", "null"):
            if name not in out:
                out.append(name)
    return tuple(out)


def _coerce_int(value: Any, field_name: str, context: str) -> int:
    if isinstance(value, bool):
        raise ValueError(f"{context}: {field_name} must be an integer, got bool")
    if isinstance(value, int):
        return value
    if isinstance(value, str):
        text = value.strip()
        if re.fullmatch(r"-?[0-9]+", text):
            return int(text)
    raise ValueError(f"{context}: invalid integer for {field_name}: {value!r}")


def _event_from_mapping(
    obj: Dict[str, Any], line_no: Optional[int], context: str
) -> OrganEvent:
    organ = obj.get("organ") or obj.get("name")
    if not isinstance(organ, str) or not organ.strip():
        raise ValueError(f"{context}: missing organ name")
    organ = organ.strip()
    if "start_ms" not in obj or "ready_ms" not in obj:
        raise ValueError(f"{context}: organ '{organ}' missing start_ms or ready_ms")
    start_ms = _coerce_int(obj["start_ms"], "start_ms", context)
    ready_ms = _coerce_int(obj["ready_ms"], "ready_ms", context)
    deps = _parse_deps_value(obj.get("deps"))
    return OrganEvent(
        organ=organ,
        start_ms=start_ms,
        ready_ms=ready_ms,
        deps=deps,
        line_no=line_no,
    )


def detect_stall_markers(text: str) -> List[StallMarker]:
    """Scan raw telemetry text for SELF_WAIT, deadlock, stall, or panic markers."""
    markers: List[StallMarker] = []
    for idx, raw_line in enumerate(text.splitlines(), start=1):
        for kind, pattern in _STALL_MARKER_PATTERNS:
            if pattern.search(raw_line):
                markers.append(
                    StallMarker(kind=kind, line_no=idx, line=raw_line.strip())
                )
                break
    return markers


def parse_boot_telemetry(
    raw: str,
) -> Tuple[List[OrganEvent], List[StallMarker], List[str]]:
    """Parse serial `[boot] ...` lines and/or JSON/NDJSON boot telemetry.

    Returns `(events, stall_markers, parse_errors)`.
    """
    events: List[OrganEvent] = []
    errors: List[str] = []
    stall_markers = detect_stall_markers(raw)

    stripped = raw.strip()
    if not stripped:
        return events, stall_markers, ["empty telemetry input"]

    # Attempt whole-document JSON parsing first (JSON array or envelope object).
    if stripped[0] in "[{":
        try:
            doc = json.loads(stripped)
        except json.JSONDecodeError:
            doc = None
        if doc is not None:
            records: Optional[List[Any]] = None
            if isinstance(doc, list):
                records = doc
            elif isinstance(doc, dict):
                if "organs" in doc and isinstance(doc["organs"], list):
                    records = doc["organs"]
                elif "events" in doc and isinstance(doc["events"], list):
                    records = doc["events"]
                elif "organ" in doc or "name" in doc:
                    records = [doc]
                if isinstance(doc.get("raw_log"), str):
                    extra_markers = detect_stall_markers(doc["raw_log"])
                    for m in extra_markers:
                        if m not in stall_markers:
                            stall_markers.append(m)
            if records is not None:
                for idx, item in enumerate(records):
                    if not isinstance(item, dict):
                        errors.append(
                            f"JSON record #{idx}: expected object, got {type(item).__name__}"
                        )
                        continue
                    try:
                        events.append(
                            _event_from_mapping(item, None, f"JSON record #{idx}")
                        )
                    except ValueError as exc:
                        errors.append(str(exc))
                return events, stall_markers, errors

    # Line-by-line parsing supporting serial `[boot] ...` lines and NDJSON lines.
    for line_no, raw_line in enumerate(raw.splitlines(), start=1):
        line = raw_line.strip()
        if not line:
            continue

        # NDJSON line support
        if line.startswith("{") and line.endswith("}"):
            try:
                obj = json.loads(line)
            except json.JSONDecodeError:
                obj = None
            if isinstance(obj, dict) and ("organ" in obj or "name" in obj):
                try:
                    events.append(
                        _event_from_mapping(obj, line_no, f"line {line_no}")
                    )
                except ValueError as exc:
                    errors.append(str(exc))
                continue

        match = _BOOT_LINE_RE.search(line)
        if not match:
            continue

        body = match.group("body")
        kv = dict(_KV_RE.findall(body))
        if "organ" not in kv:
            # Ignore non-organ `[boot]` log lines (e.g. banners or stall lines).
            continue

        try:
            events.append(_event_from_mapping(kv, line_no, f"line {line_no}"))
        except ValueError as exc:
            errors.append(str(exc))

    return events, stall_markers, errors


def _pinpoint_cycles(
    nodes: Sequence[str], adj: Dict[str, List[str]]
) -> List[List[str]]:
    """Find elementary directed cycles among remaining unvisited DAG nodes.

    Edges in `adj` point `dep -> dependent` (or `organ -> dep`); we follow
    `organ -> dep` so cycle reports read `A -> B -> A` ("A depends on B...").
    """
    node_set: Set[str] = set(nodes)
    visited: Set[str] = set()
    on_stack: Set[str] = set()
    stack: List[str] = []
    cycles: List[List[str]] = []
    seen_canonical: Set[Tuple[str, ...]] = set()

    def canonical_cycle(path: List[str]) -> Tuple[str, ...]:
        ring = path[:-1]
        min_idx = min(range(len(ring)), key=lambda i: ring[i])
        return tuple(ring[min_idx:] + ring[:min_idx])

    def dfs(u: str) -> None:
        visited.add(u)
        on_stack.add(u)
        stack.append(u)
        for v in adj.get(u, ()):
            if v not in node_set:
                continue
            if v in on_stack:
                idx = stack.index(v)
                cyc = stack[idx:] + [v]
                key = canonical_cycle(cyc)
                if key not in seen_canonical:
                    seen_canonical.add(key)
                    cycles.append(cyc)
            elif v not in visited:
                dfs(v)
        stack.pop()
        on_stack.remove(u)

    for n in sorted(node_set):
        if n not in visited:
            dfs(n)

    return cycles


def _kahn_waves(
    organs: Dict[str, OrganEvent],
) -> Tuple[List[List[str]], List[List[str]]]:
    """Run Kahn's algorithm wave-by-wave to compute topological waves or cycles.

    Returns `(waves, cycles)`. Only dependencies present in `organs` are wired
    into the graph (missing dependencies are validated separately).
    """
    in_degree: Dict[str, int] = {name: 0 for name in organs}
    dependents: Dict[str, List[str]] = {name: [] for name in organs}
    deps_graph: Dict[str, List[str]] = {name: [] for name in organs}

    for name, ev in organs.items():
        for dep in ev.deps:
            if dep in organs:
                in_degree[name] += 1
                dependents[dep].append(name)
                deps_graph[name].append(dep)

    waves: List[List[str]] = []
    ready: List[str] = sorted(n for n, deg in in_degree.items() if deg == 0)
    visited_count = 0

    while ready:
        wave = list(ready)
        waves.append(wave)
        visited_count += len(wave)
        next_ready: List[str] = []
        for u in wave:
            for v in dependents[u]:
                in_degree[v] -= 1
                if in_degree[v] == 0:
                    next_ready.append(v)
        ready = sorted(next_ready)

    if visited_count < len(organs):
        remaining = [n for n, deg in in_degree.items() if deg > 0]
        cycles = _pinpoint_cycles(remaining, deps_graph)
        if not cycles:
            cycles = [remaining + [remaining[0]]]
        return waves, cycles

    return waves, []


def _compute_critical_path(
    organs: Dict[str, OrganEvent], waves: Sequence[Sequence[str]]
) -> Tuple[int, List[str]]:
    """Compute the DAG longest-duration critical path in topological order."""
    dist: Dict[str, int] = {}
    pred: Dict[str, Optional[str]] = {}

    for wave in waves:
        for name in wave:
            ev = organs[name]
            best_dep: Optional[str] = None
            best_dep_dist = 0
            for dep in ev.deps:
                if dep in dist:
                    if dist[dep] > best_dep_dist or (
                        dist[dep] == best_dep_dist
                        and best_dep is not None
                        and dep < best_dep
                    ):
                        best_dep_dist = dist[dep]
                        best_dep = dep
            dist[name] = best_dep_dist + ev.duration_ms
            pred[name] = best_dep

    if not dist:
        return 0, []

    end_node = max(dist.keys(), key=lambda n: (dist[n], n))
    path: List[str] = []
    cur: Optional[str] = end_node
    while cur is not None:
        path.append(cur)
        cur = pred[cur]
    path.reverse()
    return dist[end_node], path


def verify_boot_telemetry(
    raw: str, budget_ms: int = COLD_BOOT_BUDGET_MS
) -> BootTelemetryReport:
    """Parse and verify a SexOS serial or JSON boot telemetry capture."""
    events, stall_markers, errors = parse_boot_telemetry(raw)

    organs: Dict[str, OrganEvent] = {}
    for ev in events:
        if ev.organ in organs:
            errors.append(
                f"duplicate organ telemetry record for '{ev.organ}'"
            )
            continue
        if ev.start_ms < 0 or ev.ready_ms < 0:
            errors.append(
                f"organ '{ev.organ}' has negative timestamp "
                f"(start_ms={ev.start_ms}, ready_ms={ev.ready_ms})"
            )
        if ev.ready_ms < ev.start_ms:
            errors.append(
                f"organ '{ev.organ}' ready_ms ({ev.ready_ms}) < start_ms ({ev.start_ms})"
            )
        organs[ev.organ] = ev

    if not organs:
        errors.append("no boot organ telemetry events found")

    for marker in stall_markers:
        errors.append(
            f"stall/deadlock marker detected [{marker.kind}] at line "
            f"{marker.line_no}: {marker.line}"
        )

    # Check for missing dependencies and self-dependencies.
    missing_deps: List[Tuple[str, str]] = []
    for name, ev in organs.items():
        for dep in ev.deps:
            if dep not in organs:
                missing_deps.append((name, dep))
                errors.append(
                    f"organ '{name}' references missing dependency '{dep}'"
                )

    # Validate DAG acyclicity via Kahn's algorithm.
    waves, cycles = _kahn_waves(organs) if organs else ([], [])
    for cyc in cycles:
        errors.append(f"dependency cycle detected: {' -> '.join(cyc)}")

    organ_wave: Dict[str, int] = {}
    for w_idx, wave in enumerate(waves):
        for name in wave:
            organ_wave[name] = w_idx

    # Verify dependency readiness ordering: every organ starts >= dep ready_ms.
    dep_violations: List[DependencyViolation] = []
    for name, ev in organs.items():
        for dep in ev.deps:
            if dep not in organs or dep == name:
                continue
            dep_ev = organs[dep]
            if ev.start_ms < dep_ev.ready_ms:
                violation = DependencyViolation(
                    organ=name,
                    dep=dep,
                    organ_start_ms=ev.start_ms,
                    dep_ready_ms=dep_ev.ready_ms,
                )
                dep_violations.append(violation)
                errors.append(
                    f"dependency violation: '{name}' started at {ev.start_ms} ms "
                    f"before '{dep}' was ready at {dep_ev.ready_ms} ms "
                    f"(early by {violation.early_by_ms} ms)"
                )

    # Compute timing, critical path, speedup, and budget metrics.
    if organs:
        boot_start_ms = min(ev.start_ms for ev in organs.values())
        total_boot_ms = max(ev.ready_ms for ev in organs.values())
        serial_sum_ms = sum(max(0, ev.duration_ms) for ev in organs.values())
        max_parallelism = max((len(w) for w in waves), default=0)
        if not cycles:
            critical_path_ms, critical_path = _compute_critical_path(organs, waves)
        else:
            critical_path_ms, critical_path = 0, []
        speedup_ratio = (
            (serial_sum_ms / total_boot_ms) if total_boot_ms > 0 else 1.0
        )
        speedup_pct = (
            ((serial_sum_ms - total_boot_ms) / serial_sum_ms) * 100.0
            if serial_sum_ms > 0
            else 0.0
        )
        budget_ok = total_boot_ms < budget_ms
        headroom_ms = budget_ms - total_boot_ms
        if not budget_ok:
            errors.append(
                f"cold-boot budget exceeded: {total_boot_ms} ms >= {budget_ms} ms "
                f"(overrun by {total_boot_ms - budget_ms} ms)"
            )
    else:
        boot_start_ms = 0
        total_boot_ms = 0
        serial_sum_ms = 0
        max_parallelism = 0
        critical_path_ms = 0
        critical_path = []
        speedup_ratio = 0.0
        speedup_pct = 0.0
        budget_ok = False
        headroom_ms = budget_ms

    ok = (
        len(organs) > 0
        and not errors
        and not cycles
        and not missing_deps
        and not dep_violations
        and not stall_markers
        and budget_ok
    )

    return BootTelemetryReport(
        ok=ok,
        budget_ms=budget_ms,
        organs=organs,
        waves=waves,
        organ_wave=organ_wave,
        critical_path=critical_path,
        critical_path_ms=critical_path_ms,
        total_boot_ms=total_boot_ms,
        boot_start_ms=boot_start_ms,
        serial_sum_ms=serial_sum_ms,
        speedup_ratio=speedup_ratio,
        speedup_pct=speedup_pct,
        max_parallelism=max_parallelism,
        budget_ok=budget_ok,
        headroom_ms=headroom_ms,
        cycles=cycles,
        missing_deps=missing_deps,
        dependency_violations=dep_violations,
        stall_markers=stall_markers,
        errors=errors,
    )


def render_ascii_gantt(
    report: BootTelemetryReport, width: int = 50
) -> str:
    """Render an ASCII Gantt chart for the verified boot telemetry report."""
    if not report.organs:
        return "(no organ telemetry events)"

    width = max(20, width)
    scale_max = max(report.total_boot_ms, report.budget_ms, 1)
    crit_set = set(report.critical_path)

    # Order organs by (wave, start_ms, organ_name) for readable timeline layout.
    ordered = sorted(
        report.organs.values(),
        key=lambda ev: (
            report.organ_wave.get(ev.organ, 999),
            ev.start_ms,
            ev.organ,
        ),
    )

    name_col = max(len("Organ"), max(len(ev.organ) for ev in ordered))
    budget_col = min(
        width - 1, int(round((report.budget_ms / scale_max) * (width - 1)))
    )

    lines: List[str] = []
    # Millisecond ruler header
    ruler = [" "] * width
    ruler[0] = "|"
    mid_col = width // 2
    ruler[mid_col] = "|"
    ruler[width - 1] = "|"
    if 0 < budget_col < width - 1:
        ruler[budget_col] = "B"

    label_0 = "0ms"
    label_mid = f"{scale_max // 2}ms"
    label_end = f"{scale_max}ms"
    axis_labels = [" "] * (width + len(label_end) + 2)
    for idx, ch in enumerate(label_0):
        axis_labels[idx] = ch
    mid_pos = max(len(label_0) + 1, mid_col - len(label_mid) // 2)
    for idx, ch in enumerate(label_mid):
        if mid_pos + idx < len(axis_labels):
            axis_labels[mid_pos + idx] = ch
    end_pos = max(mid_pos + len(label_mid) + 1, width - len(label_end))
    for idx, ch in enumerate(label_end):
        if end_pos + idx < len(axis_labels):
            axis_labels[end_pos + idx] = ch

    lines.append(f"{' ' * (name_col + 3)}{''.join(axis_labels).rstrip()}")
    lines.append(f"{'Organ':<{name_col}} | {''.join(ruler)} | Window")
    lines.append(f"{'-' * name_col}-+-{'-' * width}-+------------------")

    for ev in ordered:
        bar = ["."] * width
        if 0 < budget_col < width - 1:
            bar[budget_col] = "|"
        s_col = max(
            0, min(width - 1, int((ev.start_ms / scale_max) * width))
        )
        e_col = max(
            s_col + 1,
            min(width, int(round((ev.ready_ms / scale_max) * width))),
        )
        fill = "#" if ev.organ in crit_set else "="
        if ev.duration_ms <= 0:
            bar[s_col] = "*"
        else:
            for c in range(s_col, min(width, e_col)):
                bar[c] = fill
        tag = " [CRIT]" if ev.organ in crit_set else ""
        lines.append(
            f"{ev.organ:<{name_col}} | {''.join(bar)} | "
            f"{ev.start_ms:>4}-{ev.ready_ms:<4} ms ({ev.duration_ms} ms){tag}"
        )

    lines.append(
        f"Legend: # = critical path, = = parallel organ, | / B = budget ({report.budget_ms} ms)"
    )
    return "\n".join(lines)


def render_markdown_report(
    report: BootTelemetryReport, gantt_width: int = 50
) -> str:
    """Render a complete Markdown Boot Timeline report with ASCII Gantt chart."""
    status = "PASS" if report.ok else "FAIL"
    crit_chain = " -> ".join(report.critical_path) if report.critical_path else "n/a"

    out: List[str] = [
        f"# SexOS Parallel Boot Telemetry Report — **{status}**",
        "",
        "## Summary",
        "",
        f"- **Status:** `{status}`",
        f"- **Organs:** `{len(report.organs)}` across `{len(report.waves)}` waves (max parallelism: `{report.max_parallelism}`)",
        f"- **Total Cold-Boot Time:** `{report.total_boot_ms} ms` (budget: `< {report.budget_ms} ms`, headroom: `{report.headroom_ms:+d} ms`)",
        f"- **Critical Path:** `{report.critical_path_ms} ms` (`{crit_chain}`)",
        f"- **Serial Sum:** `{report.serial_sum_ms} ms`",
        f"- **Parallel Speedup:** `{report.speedup_ratio:.2f}x` (`{report.speedup_pct:.1f}%` reduction)",
        "",
    ]

    if report.errors:
        out.append("## Diagnostics / Failures")
        out.append("")
        for err in report.errors:
            out.append(f"- {err}")
        out.append("")

    out.extend(
        [
            "## Boot Timeline",
            "",
            "| Wave | Organ | Start (ms) | Ready (ms) | Duration (ms) | Deps | Critical |",
            "| ---: | :--- | ---: | ---: | ---: | :--- | :---: |",
        ]
    )

    crit_set = set(report.critical_path)
    ordered = sorted(
        report.organs.values(),
        key=lambda ev: (
            report.organ_wave.get(ev.organ, 999),
            ev.start_ms,
            ev.organ,
        ),
    )
    for ev in ordered:
        wave_str = (
            str(report.organ_wave[ev.organ])
            if ev.organ in report.organ_wave
            else "cycle"
        )
        deps_str = ", ".join(ev.deps) if ev.deps else "none"
        crit_str = "yes" if ev.organ in crit_set else "no"
        out.append(
            f"| {wave_str} | `{ev.organ}` | {ev.start_ms} | {ev.ready_ms} | "
            f"{ev.duration_ms} | {deps_str} | {crit_str} |"
        )

    out.extend(
        [
            "",
            "## ASCII Gantt Chart",
            "",
            "```text",
            render_ascii_gantt(report, width=gantt_width),
            "```",
            "",
        ]
    )
    return "\n".join(out)


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(
        description="Verify SexOS parallel boot DAG & live serial boot telemetry."
    )
    parser.add_argument(
        "input",
        nargs="?",
        help="Path to serial boot log or JSON telemetry file (use '-' for stdin).",
    )
    parser.add_argument(
        "--budget-ms",
        type=int,
        default=COLD_BOOT_BUDGET_MS,
        help=f"Cold-boot latency budget in ms (default: {COLD_BOOT_BUDGET_MS}).",
    )
    parser.add_argument(
        "--format",
        choices=("markdown", "json"),
        default="markdown",
        help="Output format (default: markdown).",
    )
    parser.add_argument(
        "--gantt-width",
        type=int,
        default=50,
        help="Character width of the ASCII Gantt bar area (default: 50).",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=None,
        help="Optional output file path.",
    )
    parser.add_argument(
        "--canonical-demo",
        action="store_true",
        help="Run against the canonical 13-organ 850 ms SexOS boot telemetry fixture.",
    )
    args = parser.parse_args(argv)

    if args.canonical_demo:
        raw = canonical_13_organ_log()
    elif args.input is None or args.input == "-":
        raw = sys.stdin.read()
    else:
        raw = Path(args.input).read_text(encoding="utf-8")

    report = verify_boot_telemetry(raw, budget_ms=args.budget_ms)

    if args.format == "json":
        rendered = json.dumps(report.to_dict(), indent=2) + "\n"
    else:
        rendered = render_markdown_report(report, gantt_width=args.gantt_width)

    if args.output is not None:
        args.output.write_text(rendered, encoding="utf-8")
    else:
        sys.stdout.write(rendered)

    return 0 if report.ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
