#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Automated Alienware x17 bare-metal post-OTA proof checklist runner.

Validates a SexOS tether session log (produced by `scripts/tether_host.py`)
against the required post-OTA hardware and subsystem proof markers:

  1. boot       Kernel/display/IOMMU bring-up markers present
  2. wifi       Intel Wi-Fi firmware, link, and IP up
  3. trackpad   I2C/HID precision touchpad discovered and ready
  4. audio_out  HDA audio codec and output route ready
  5. mic        HDA microphone / capture input pin discovered
  6. nvme       NVMe drive and namespace enumerated
  7. spindle    Spindle shell & tether command loop responsive
  8. loom       Loom (files) app & mounted volumes operational
  9. no_crashes Zero kernel panics, service restarts, or fatal app errors

Emits a structured JSON receipt and/or human-readable Markdown receipt, and
exits 0 only when every required check passes (or with `--allow-unknown` when
no check explicitly failed).

Examples:
  python3 scripts/x17_tether_proof.py tether-logs/current.log
  python3 scripts/x17_tether_proof.py --tether-dir ./tether-logs --out-dir ./receipts
  python3 scripts/x17_tether_proof.py session.log --format json --ota-version 1.0.42
"""

from __future__ import annotations

import argparse
import dataclasses
import datetime
import json
import os
import re
import sys
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Sequence, Tuple

TAG_LINE_RE = re.compile(r"\[([a-z0-9_.]+)\]\s*(.*)")
FIELD_RE = re.compile(r'([A-Za-z0-9_]+)=("([^"]*)"|\S+)')
REMOTE_ECHO_RE = re.compile(r"^\s*remote>\s+\S+")


@dataclasses.dataclass(frozen=True)
class CheckSpec:
    check_id: str
    title: str
    good_patterns: Tuple[str, ...]
    bad_patterns: Tuple[str, ...]
    failure_hint: str
    allow_remote_echo: bool = False
    require_good: bool = True


# Pattern syntax matches scripts/hw_report.py:
#   "tag"            matches exact [tag] or prefix [tag.*]
#   "tag key=value"  additionally requires field key==value
CHECKS: Tuple[CheckSpec, ...] = (
    CheckSpec(
        check_id="boot",
        title="Boot markers",
        good_patterns=(
            "hw.census",
            "hw.device",
            "iommu.enabled",
            "display.intel",
            "display.chrome.metrics",
            "kernel.vmd.done",
            "kernel.safe_start",
        ),
        bad_patterns=(
            "display.intel.failed",
            "sexacpi.aml.fatal",
            "sexacpi.fadt.refused",
        ),
        failure_hint="Core boot/display/ACPI bring-up reported a failure.",
    ),
    CheckSpec(
        check_id="wifi",
        title="Wi-Fi",
        good_patterns=(
            "wifi.ready",
            "wifi.link.up",
            "wifi.link.ip",
            "wifi.link.dhcp",
            "wifi.alive",
        ),
        bad_patterns=(
            "wifi.failed",
            "wifi.unsupported",
            "wifi.lease.bad",
        ),
        failure_hint="Wi-Fi driver failed to initialize or acquire a link/lease.",
    ),
    CheckSpec(
        check_id="trackpad",
        title="Trackpad",
        good_patterns=(
            "sexinput.touchpad.ready",
            "sexinput.touchpad.found",
            "sexinput.touchpad.event",
        ),
        bad_patterns=(
            "sexinput.touchpad.reject",
            "sexinput.touchpad.fail",
            "sexinput.touchpad.stopped",
            "sexinput.touchpad.absent",
            "sexinput.touchpad.read.fail",
        ),
        failure_hint="Touchpad was rejected, absent, or stopped reporting.",
    ),
    CheckSpec(
        check_id="audio_out",
        title="Audio out",
        good_patterns=(
            "bell.hda.ready",
            "bell.hda.codec",
            "bell.hda.route",
            "bell.sound.chime",
            "bell.sound.tone",
        ),
        bad_patterns=(
            "bell.hda.failed",
        ),
        failure_hint="HDA audio output codec or routing failed.",
    ),
    CheckSpec(
        check_id="mic",
        title="Microphone",
        good_patterns=(
            "bell.hda.mic",
            "bell.hda.input",
            "bell.hda.pin.in",
        ),
        bad_patterns=(
            "bell.hda.mic.failed",
            "bell.hda.failed",
        ),
        failure_hint="HDA microphone/capture input path failed.",
    ),
    CheckSpec(
        check_id="nvme",
        title="NVMe storage",
        good_patterns=(
            "sexdrive.nvme.drive",
            "sexdrive.nvme.namespace",
            "sexdrive.nvme.irq mode=msix",
            "kernel.pci.nvme.found",
        ),
        bad_patterns=(
            "sexdrive.nvme.refused",
            "sexdrive.nvme.err",
            "sexdrive.nvme.namespace.refused",
        ),
        failure_hint="NVMe controller or namespace was refused or errored.",
    ),
    CheckSpec(
        check_id="spindle",
        title="Spindle & tether",
        good_patterns=(
            "spindle.status.panel",
            "spindle.autoconf.tether",
            "spindle.autoconf.wifi",
            "spindle.fs.line",
            "tether.app",
        ),
        bad_patterns=(
            "spindle.fatal",
            "spindle.autoconf.timeout",
            "tether.fatal",
        ),
        failure_hint="Spindle or tether reported a fatal error or timeout.",
        allow_remote_echo=True,
    ),
    CheckSpec(
        check_id="loom",
        title="Loom (files)",
        good_patterns=(
            "files.app.list",
            "files.app.open",
            "files.app.indexed",
            "files.app.home.unlocked",
            "files.app.job.done",
            "files.media.mounted",
        ),
        bad_patterns=(
            "files.app.fatal",
            "files.app.list.failed",
            "files.app.open.failed",
            "files.app.job.failed",
            "files.app.home.refused",
        ),
        failure_hint="Loom file manager reported a failure or refused home unlock.",
    ),
    CheckSpec(
        check_id="no_crashes",
        title="Zero crashes / panics",
        good_patterns=(),
        bad_patterns=(
            "panic_handler",
            "crash.record",
            "service.restarted",
            "sexacpi.aml.panic",
            "sexuvc.panic",
            "tether.fatal",
            "files.app.fatal",
        ),
        failure_hint="A kernel panic, crash record, or service restart occurred.",
        require_good=False,
    ),
)


@dataclasses.dataclass
class ParsedLine:
    line_no: int
    tag: str
    fields: Dict[str, str]
    text: str


@dataclasses.dataclass
class CheckResult:
    check_id: str
    title: str
    status: str  # "pass" | "fail" | "unknown"
    good_count: int
    bad_count: int
    evidence: List[str]
    failure_hint: str

    def to_dict(self) -> Dict[str, object]:
        return {
            "id": self.check_id,
            "title": self.title,
            "status": self.status,
            "good_count": self.good_count,
            "bad_count": self.bad_count,
            "evidence": self.evidence,
            "failure_hint": self.failure_hint,
        }


def parse_log(text: str) -> Tuple[List[ParsedLine], List[str]]:
    """Parse structured `[tag] k=v` lines and collect `remote>` echo lines."""
    parsed: List[ParsedLine] = []
    remote_echoes: List[str] = []
    for idx, raw in enumerate(text.splitlines(), start=1):
        stripped = raw.strip()
        if not stripped:
            continue
        if REMOTE_ECHO_RE.match(stripped):
            remote_echoes.append(stripped)
        m = TAG_LINE_RE.search(stripped)
        if not m:
            continue
        tag, rest = m.group(1), m.group(2)
        fields = {
            k: (q if q is not None and v.startswith('"') else v)
            for k, v, q in FIELD_RE.findall(rest)
        }
        parsed.append(ParsedLine(line_no=idx, tag=tag, fields=fields, text=stripped))
    return parsed, remote_echoes


def matches_pattern(line: ParsedLine, pattern: str) -> bool:
    tag, _, need = pattern.partition(" ")
    if not (line.tag == tag or line.tag.startswith(tag + ".")):
        return False
    for pair in need.split():
        k, _, v = pair.partition("=")
        if line.fields.get(k) != v:
            return False
    return True


def evaluate_log(
    text: str,
    *,
    source: str = "<stdin>",
    machine: str = "x17r1",
    ota_version: Optional[str] = None,
    generated_at: Optional[str] = None,
) -> Dict[str, object]:
    """Evaluate a tether session log and return a structured proof receipt dict."""
    lines, remote_echoes = parse_log(text)
    results: List[CheckResult] = []

    for spec in CHECKS:
        good_hits = [
            ln.text for ln in lines if any(matches_pattern(ln, p) for p in spec.good_patterns)
        ]
        if spec.allow_remote_echo and remote_echoes:
            good_hits.extend(remote_echoes)
        bad_hits = [
            ln.text for ln in lines if any(matches_pattern(ln, p) for p in spec.bad_patterns)
        ]

        if bad_hits:
            status = "fail"
            evidence = bad_hits[:5]
            hint = spec.failure_hint
        elif good_hits or not spec.require_good:
            status = "pass"
            evidence = good_hits[:5]
            hint = ""
        else:
            status = "unknown"
            evidence = []
            hint = f"No evidence found for {spec.title.lower()} in tether log."

        results.append(
            CheckResult(
                check_id=spec.check_id,
                title=spec.title,
                status=status,
                good_count=len(good_hits),
                bad_count=len(bad_hits),
                evidence=evidence,
                failure_hint=hint,
            )
        )

    counts = {
        "pass": sum(r.status == "pass" for r in results),
        "fail": sum(r.status == "fail" for r in results),
        "unknown": sum(r.status == "unknown" for r in results),
    }
    if counts["fail"] > 0:
        overall = "fail"
    elif counts["unknown"] > 0:
        overall = "incomplete"
    else:
        overall = "pass"

    timestamp = generated_at or datetime.datetime.now(datetime.timezone.utc).strftime(
        "%Y-%m-%dT%H:%M:%SZ"
    )
    return {
        "schema_version": 1,
        "machine": machine,
        "ota_version": ota_version or "unspecified",
        "source": source,
        "generated_at": timestamp,
        "parsed_tag_lines": len(lines),
        "remote_command_echoes": len(remote_echoes),
        "overall": overall,
        "summary": counts,
        "checks": [r.to_dict() for r in results],
    }


STATUS_BADGE = {
    "pass": "PASS",
    "fail": "FAIL",
    "unknown": "MISSING",
}


def render_markdown(receipt: Dict[str, object]) -> str:
    """Render a proof receipt dictionary as a concise Markdown checklist."""
    summary = receipt["summary"]
    assert isinstance(summary, dict)
    checks = receipt["checks"]
    assert isinstance(checks, list)

    lines = [
        f"# x17 Bare-Metal Proof Receipt ({receipt['machine']})",
        "",
        f"- **Overall**: `{str(receipt['overall']).upper()}`",
        f"- **OTA Version**: `{receipt['ota_version']}`",
        f"- **Source Log**: `{receipt['source']}`",
        f"- **Generated At**: `{receipt['generated_at']}`",
        (
            f"- **Summary**: {summary['pass']} pass, {summary['fail']} fail, "
            f"{summary['unknown']} missing ({receipt['parsed_tag_lines']} tagged lines, "
            f"{receipt['remote_command_echoes']} remote echoes)"
        ),
        "",
        "| Check | Status | Evidence / Notes |",
        "|---|---|---|",
    ]
    for chk in checks:
        assert isinstance(chk, dict)
        status = STATUS_BADGE.get(str(chk["status"]), str(chk["status"]).upper())
        evidence = chk.get("evidence") or []
        note = str(chk.get("failure_hint") or "")
        if evidence:
            ev_str = "<br>".join(f"`{str(e).replace('|', '\\|')[:140]}`" for e in evidence[:3])
            detail = f"{note}<br>{ev_str}" if note else ev_str
        else:
            detail = note or "—"
        lines.append(f"| {chk['title']} (`{chk['id']}`) | **{status}** | {detail} |")
    lines.append("")
    return "\n".join(lines)


def resolve_log_path(log: Optional[str], tether_dir: Optional[str]) -> Path:
    if log:
        return Path(log)
    base = Path(tether_dir or "tether-logs")
    current = base / "current.log"
    if current.exists():
        return current
    sessions = sorted(base.glob("session-*.log"))
    if sessions:
        return sessions[-1]
    return current


def exit_code_for(receipt: Dict[str, object], allow_unknown: bool = False) -> int:
    overall = receipt["overall"]
    if overall == "pass":
        return 0
    if allow_unknown and overall == "incomplete":
        return 0
    return 1


def main(argv: Optional[Sequence[str]] = None) -> int:
    ap = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    ap.add_argument("log", nargs="?", help="Path to a tether session log file (or '-' for stdin)")
    ap.add_argument(
        "--tether-dir",
        default=None,
        help="Tether log directory containing current.log (default: ./tether-logs when no log arg is given)",
    )
    ap.add_argument("--machine", default="x17r1", help="Target machine identifier (default: x17r1)")
    ap.add_argument("--ota-version", default=None, help="OTA build/commit version being verified")
    ap.add_argument(
        "--format",
        choices=("markdown", "json"),
        default="markdown",
        help="Output format printed to stdout (default: markdown)",
    )
    ap.add_argument("--json-out", default=None, help="Write JSON receipt to this path")
    ap.add_argument("--md-out", default=None, help="Write Markdown receipt to this path")
    ap.add_argument(
        "--out-dir",
        default=None,
        help="Write both x17-proof-receipt.json and x17-proof-receipt.md into this directory",
    )
    ap.add_argument(
        "--allow-unknown",
        action="store_true",
        help="Exit 0 if no checks explicitly failed even when some checks lack log evidence",
    )
    args = ap.parse_args(argv)

    if args.log == "-":
        text = sys.stdin.read()
        source = "<stdin>"
    else:
        log_path = resolve_log_path(args.log, args.tether_dir)
        if not log_path.is_file():
            print(f"[x17_tether_proof] error: log file not found: {log_path}", file=sys.stderr)
            return 2
        text = log_path.read_text(encoding="utf-8", errors="replace")
        source = str(log_path)

    receipt = evaluate_log(
        text,
        source=source,
        machine=args.machine,
        ota_version=args.ota_version,
    )
    md_text = render_markdown(receipt)
    json_text = json.dumps(receipt, indent=2) + "\n"

    json_out = Path(args.json_out) if args.json_out else None
    md_out = Path(args.md_out) if args.md_out else None
    if args.out_dir:
        out_dir = Path(args.out_dir)
        out_dir.mkdir(parents=True, exist_ok=True)
        json_out = json_out or (out_dir / "x17-proof-receipt.json")
        md_out = md_out or (out_dir / "x17-proof-receipt.md")

    if json_out:
        json_out.parent.mkdir(parents=True, exist_ok=True)
        json_out.write_text(json_text, encoding="utf-8")
    if md_out:
        md_out.parent.mkdir(parents=True, exist_ok=True)
        md_out.write_text(md_text, encoding="utf-8")

    sys.stdout.write(json_text if args.format == "json" else md_text)
    return exit_code_for(receipt, allow_unknown=args.allow_unknown)


if __name__ == "__main__":
    sys.exit(main())
