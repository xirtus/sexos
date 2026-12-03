#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""ELF Binary Size & Bloat Budget Tracker for SexOS.

Scans built SexOS ELF binaries (kernel, servers, apps), extracts `.text`,
`.rodata`, `.data`, `.bss`, and total section bytes (via `llvm-size`,
`readelf`, or `size`, with a built-in pure-Python ELF64/ELF32 fallback so it
works on any host), compares against a declarative budget JSON
(`docs/perf/binary_budgets.json`), detects regressions above a configurable
threshold (default +5%), and renders a Markdown summary table plus JSON report.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import struct
import subprocess
import sys
from dataclasses import asdict, dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Mapping, Optional, Sequence, Tuple

SCRIPT_DIR = Path(__file__).resolve().parent
ROOT = SCRIPT_DIR.parent
DEFAULT_BUDGET_PATH = ROOT / "docs/perf/binary_budgets.json"

ELF_MAGIC = b"\x7fELF"
ELFCLASS32 = 1
ELFCLASS64 = 2
ELFDATA2LSB = 1
ELFDATA2MSB = 2
SHF_ALLOC = 0x2
SHT_NOBITS = 8


class ElfParseError(ValueError):
    """Raised when a file is not a valid ELF binary or cannot be parsed."""


@dataclass(frozen=True)
class BinarySizes:
    name: str
    path: str
    backend: str
    text_bytes: int
    rodata_bytes: int
    data_bytes: int
    bss_bytes: int
    other_alloc_bytes: int
    total_bytes: int
    file_bytes: int

    def to_dict(self) -> Dict[str, Any]:
        return asdict(self)


def _classify_section(name: str, sizes: Dict[str, int], size: int, is_alloc: bool = True, is_nobits: bool = False) -> None:
    if size <= 0:
        return
    if name == ".text" or name.startswith(".text."):
        sizes["text"] += size
    elif name == ".rodata" or name.startswith(".rodata."):
        sizes["rodata"] += size
    elif name in (".data", ".sdata") or name.startswith(".data.") or name.startswith(".sdata."):
        sizes["data"] += size
    elif name in (".bss", ".sbss") or name.startswith(".bss.") or name.startswith(".sbss.") or is_nobits:
        if name in (".bss", ".sbss") or name.startswith(".bss.") or name.startswith(".sbss."):
            sizes["bss"] += size
        elif is_alloc:
            sizes["other_alloc"] += size
    elif is_alloc:
        sizes["other_alloc"] += size


def parse_elf_sections_python(path: Path) -> BinarySizes:
    """Pure-Python ELF64/ELF32 section size parser (zero external dependencies)."""
    raw = path.read_bytes()
    file_bytes = len(raw)
    if file_bytes < 52 or raw[:4] != ELF_MAGIC:
        raise ElfParseError(f"{path}: not an ELF binary (bad magic or truncated header)")

    ei_class = raw[4]
    ei_data = raw[5]
    if ei_data == ELFDATA2LSB:
        endian = "<"
    elif ei_data == ELFDATA2MSB:
        endian = ">"
    else:
        raise ElfParseError(f"{path}: unsupported ELF endianness {ei_data}")

    if ei_class == ELFCLASS64:
        if file_bytes < 64:
            raise ElfParseError(f"{path}: truncated ELF64 header")
        e_shoff, = struct.unpack_from(f"{endian}Q", raw, 40)
        e_shentsize, e_shnum, e_shstrndx = struct.unpack_from(f"{endian}HHH", raw, 58)
        sh_fmt = f"{endian}IIQQQQIIQQ"
        sh_min_size = 64
    elif ei_class == ELFCLASS32:
        e_shoff, = struct.unpack_from(f"{endian}I", raw, 32)
        e_shentsize, e_shnum, e_shstrndx = struct.unpack_from(f"{endian}HHH", raw, 46)
        sh_fmt = f"{endian}IIIIIIIIII"
        sh_min_size = 40
    else:
        raise ElfParseError(f"{path}: unsupported ELF class {ei_class}")

    if e_shoff == 0 or e_shnum == 0:
        # Stripped section headers; fall back to file size for total.
        return BinarySizes(
            name=path.name,
            path=str(path),
            backend="python-elf",
            text_bytes=0,
            rodata_bytes=0,
            data_bytes=0,
            bss_bytes=0,
            other_alloc_bytes=0,
            total_bytes=file_bytes,
            file_bytes=file_bytes,
        )

    if e_shentsize < sh_min_size:
        raise ElfParseError(f"{path}: invalid section header entry size {e_shentsize}")

    end_of_sh = e_shoff + e_shnum * e_shentsize
    if end_of_sh > file_bytes:
        raise ElfParseError(f"{path}: section header table extends past EOF")

    sections: List[Tuple[int, int, int, int, int]] = []
    for i in range(e_shnum):
        off = e_shoff + i * e_shentsize
        fields = struct.unpack_from(sh_fmt, raw, off)
        sh_name, sh_type, sh_flags, _sh_addr, sh_offset, sh_size = fields[:6]
        sections.append((sh_name, sh_type, sh_flags, sh_offset, sh_size))

    if e_shstrndx >= len(sections):
        raise ElfParseError(f"{path}: invalid shstrndx {e_shstrndx}")
    _, _, _, strtab_off, strtab_size = sections[e_shstrndx]
    if strtab_off + strtab_size > file_bytes:
        raise ElfParseError(f"{path}: section string table extends past EOF")
    strtab = raw[strtab_off : strtab_off + strtab_size]

    counts = {"text": 0, "rodata": 0, "data": 0, "bss": 0, "other_alloc": 0}
    for sh_name, sh_type, sh_flags, _sh_offset, sh_size in sections:
        if sh_name >= len(strtab):
            continue
        nul = strtab.find(b"\x00", sh_name)
        sec_name = strtab[sh_name : nul if nul != -1 else len(strtab)].decode("utf-8", errors="replace")
        is_alloc = bool(sh_flags & SHF_ALLOC)
        is_nobits = sh_type == SHT_NOBITS
        _classify_section(sec_name, counts, int(sh_size), is_alloc=is_alloc, is_nobits=is_nobits)

    total = counts["text"] + counts["rodata"] + counts["data"]
    return BinarySizes(
        name=path.name,
        path=str(path),
        backend="python-elf",
        text_bytes=counts["text"],
        rodata_bytes=counts["rodata"],
        data_bytes=counts["data"],
        bss_bytes=counts["bss"],
        other_alloc_bytes=counts["other_alloc"],
        total_bytes=total,
        file_bytes=file_bytes,
    )


_SIZE_A_LINE_RE = re.compile(r"^\s*(?P<name>\S+)\s+(?P<size>\d+)\s+(?P<addr>\d+)\s*$")
_READELF_SEC_RE = re.compile(
    r"^\s*\[\s*\d+\]\s+(?P<name>\S+)\s+(?P<type>\S+)\s+[0-9a-fA-F]+\s+[0-9a-fA-F]+\s+(?P<size>[0-9a-fA-F]+)\s+[0-9a-fA-F]+\s+(?P<flags>\S*)"
)


def parse_size_sysv_output(output: str, path: Path, backend: str) -> BinarySizes:
    """Parse `llvm-size -A` or GNU `size -A` output into BinarySizes."""
    counts = {"text": 0, "rodata": 0, "data": 0, "bss": 0, "other_alloc": 0}
    saw_section = False
    for line in output.splitlines():
        m = _SIZE_A_LINE_RE.match(line)
        if not m:
            continue
        sec = m.group("name")
        if sec.lower() in ("section", "total"):
            continue
        size = int(m.group("size"))
        addr = int(m.group("addr"))
        saw_section = True
        _classify_section(sec, counts, size, is_alloc=(addr != 0))
    if not saw_section:
        raise ElfParseError(f"{backend} returned no section rows for {path}")
    file_bytes = path.stat().st_size if path.exists() else 0
    total = counts["text"] + counts["rodata"] + counts["data"]
    return BinarySizes(
        name=path.name,
        path=str(path),
        backend=backend,
        text_bytes=counts["text"],
        rodata_bytes=counts["rodata"],
        data_bytes=counts["data"],
        bss_bytes=counts["bss"],
        other_alloc_bytes=counts["other_alloc"],
        total_bytes=total,
        file_bytes=file_bytes,
    )


def parse_readelf_sections_output(output: str, path: Path, backend: str = "readelf") -> BinarySizes:
    """Parse `readelf -SW` output into BinarySizes."""
    counts = {"text": 0, "rodata": 0, "data": 0, "bss": 0, "other_alloc": 0}
    saw_section = False
    for line in output.splitlines():
        m = _READELF_SEC_RE.match(line)
        if not m:
            continue
        sec = m.group("name")
        sec_type = m.group("type")
        size = int(m.group("size"), 16)
        flags = m.group("flags")
        saw_section = True
        _classify_section(sec, counts, size, is_alloc=("A" in flags), is_nobits=(sec_type == "NOBITS"))
    if not saw_section:
        raise ElfParseError(f"{backend} returned no section rows for {path}")
    file_bytes = path.stat().st_size if path.exists() else 0
    total = counts["text"] + counts["rodata"] + counts["data"]
    return BinarySizes(
        name=path.name,
        path=str(path),
        backend=backend,
        text_bytes=counts["text"],
        rodata_bytes=counts["rodata"],
        data_bytes=counts["data"],
        bss_bytes=counts["bss"],
        other_alloc_bytes=counts["other_alloc"],
        total_bytes=total,
        file_bytes=file_bytes,
    )


def _try_tool(cmd: List[str]) -> Optional[str]:
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True, check=False, timeout=15)
    except (OSError, subprocess.SubprocessError):
        return None
    if proc.returncode != 0 or not proc.stdout.strip():
        return None
    return proc.stdout


def measure_elf_binary(path: Path, backend: str = "auto") -> BinarySizes:
    """Measure an ELF binary using external tools with pure-Python ELF64 fallback."""
    if not path.is_file():
        raise FileNotFoundError(f"ELF binary not found: {path}")

    order = (
        ["llvm-size", "readelf", "size", "python"]
        if backend == "auto"
        else [backend]
    )

    last_err: Optional[Exception] = None
    for b in order:
        if b == "python":
            return parse_elf_sections_python(path)
        if b == "llvm-size":
            exe = shutil.which("llvm-size")
            if exe:
                out = _try_tool([exe, "-A", str(path)])
                if out:
                    try:
                        return parse_size_sysv_output(out, path, "llvm-size")
                    except ElfParseError as exc:
                        last_err = exc
        elif b == "readelf":
            exe = shutil.which("readelf") or shutil.which("greadelf")
            if exe:
                out = _try_tool([exe, "-SW", str(path)])
                if out:
                    try:
                        return parse_readelf_sections_output(out, path, "readelf")
                    except ElfParseError as exc:
                        last_err = exc
        elif b == "size":
            exe = shutil.which("size")
            if exe:
                out = _try_tool([exe, "-A", str(path)])
                if out:
                    try:
                        return parse_size_sysv_output(out, path, "size")
                    except ElfParseError as exc:
                        last_err = exc
        else:
            raise ValueError(f"unknown backend: {b}")

    if last_err is not None:
        raise last_err
    return parse_elf_sections_python(path)


def is_elf_file(path: Path) -> bool:
    if not path.is_file():
        return False
    try:
        with path.open("rb") as f:
            return f.read(4) == ELF_MAGIC
    except OSError:
        return False


def discover_elf_binaries(
    budget: Mapping[str, Any],
    root: Path,
    scan_dirs: Sequence[Path] = (),
    extra_binaries: Sequence[Path] = (),
) -> Dict[str, Path]:
    """Locate ELF binaries from budget candidate paths, scan dirs, and explicit files."""
    found: Dict[str, Path] = {}
    binaries_cfg = budget.get("binaries", {})

    for name, spec in binaries_cfg.items():
        for rel in spec.get("paths", ()):
            cand = Path(rel)
            if not cand.is_absolute():
                cand = root / cand
            if is_elf_file(cand):
                found[name] = cand
                break

    for d in scan_dirs:
        if not d.is_dir():
            continue
        for entry in sorted(d.iterdir()):
            if entry.is_file() and entry.name not in found:
                if entry.suffix in (".d", ".rlib", ".rmeta", ".o", ".a", ".so"):
                    continue
                if is_elf_file(entry):
                    found[entry.name] = entry

    for p in extra_binaries:
        if is_elf_file(p):
            found[p.name] = p

    return found


def evaluate_budgets(
    budget: Mapping[str, Any],
    measured: Mapping[str, BinarySizes],
    baseline_report: Optional[Mapping[str, Any]] = None,
    threshold_pct: Optional[float] = None,
    strict_missing: bool = False,
) -> Dict[str, Any]:
    """Compare measured ELF binaries against declarative budgets and regression thresholds."""
    default_thresh = float(
        threshold_pct
        if threshold_pct is not None
        else budget.get("default_regression_threshold_pct", 5.0)
    )
    categories = budget.get("categories", {})
    budget_bins = budget.get("binaries", {})
    prev_bins = (baseline_report or {}).get("binaries", {})

    all_names: List[str] = list(budget_bins.keys())
    for name in sorted(measured.keys()):
        if name not in budget_bins:
            all_names.append(name)

    rows: Dict[str, Dict[str, Any]] = {}
    passed = True
    counts = {"ok": 0, "improved": 0, "over_budget": 0, "regression": 0, "missing": 0}

    for name in all_names:
        spec = budget_bins.get(name, {})
        cat = spec.get("category", "app")
        cat_defaults = categories.get(cat, {})
        max_total = spec.get("max_total_bytes", cat_defaults.get("default_max_total_bytes"))
        max_text = spec.get("max_text_bytes")
        max_rodata = spec.get("max_rodata_bytes")
        max_data = spec.get("max_data_bytes")

        base_total: Optional[int] = None
        if name in prev_bins and isinstance(prev_bins[name], Mapping):
            prev_val = prev_bins[name].get("total_bytes")
            if isinstance(prev_val, (int, float)) and prev_val > 0:
                base_total = int(prev_val)
        if base_total is None and isinstance(spec.get("baseline_total_bytes"), (int, float)):
            base_total = int(spec["baseline_total_bytes"])

        size_info = measured.get(name)
        if size_info is None:
            status = "MISSING"
            counts["missing"] += 1
            if strict_missing:
                passed = False
            rows[name] = {
                "name": name,
                "category": cat,
                "status": status,
                "path": None,
                "backend": None,
                "text_bytes": None,
                "rodata_bytes": None,
                "data_bytes": None,
                "bss_bytes": None,
                "total_bytes": None,
                "file_bytes": None,
                "max_total_bytes": max_total,
                "baseline_total_bytes": base_total,
                "delta_pct": None,
                "violations": ["binary not found"] if strict_missing else [],
                "notes": spec.get("notes", ""),
            }
            continue

        violations: List[str] = []
        if max_total is not None and size_info.total_bytes > int(max_total):
            violations.append(
                f"total {size_info.total_bytes:,} B > budget {int(max_total):,} B"
            )
        if max_text is not None and size_info.text_bytes > int(max_text):
            violations.append(
                f".text {size_info.text_bytes:,} B > budget {int(max_text):,} B"
            )
        if max_rodata is not None and size_info.rodata_bytes > int(max_rodata):
            violations.append(
                f".rodata {size_info.rodata_bytes:,} B > budget {int(max_rodata):,} B"
            )
        if max_data is not None and size_info.data_bytes > int(max_data):
            violations.append(
                f".data {size_info.data_bytes:,} B > budget {int(max_data):,} B"
            )

        delta_pct: Optional[float] = None
        if base_total is not None and base_total > 0:
            delta_pct = round(((size_info.total_bytes - base_total) / float(base_total)) * 100.0, 2)

        is_regression = delta_pct is not None and delta_pct > default_thresh
        if is_regression:
            violations.append(
                f"regression {delta_pct:+.2f}% > +{default_thresh:.1f}% threshold vs baseline {base_total:,} B"
            )

        if violations:
            passed = False
            if any("budget" in v for v in violations):
                status = "OVER_BUDGET"
                counts["over_budget"] += 1
            else:
                status = "REGRESSION"
                counts["regression"] += 1
        elif delta_pct is not None and delta_pct < -default_thresh:
            status = "IMPROVED"
            counts["improved"] += 1
        else:
            status = "OK"
            counts["ok"] += 1

        rows[name] = {
            "name": name,
            "category": cat,
            "status": status,
            "path": size_info.path,
            "backend": size_info.backend,
            "text_bytes": size_info.text_bytes,
            "rodata_bytes": size_info.rodata_bytes,
            "data_bytes": size_info.data_bytes,
            "bss_bytes": size_info.bss_bytes,
            "total_bytes": size_info.total_bytes,
            "file_bytes": size_info.file_bytes,
            "max_total_bytes": max_total,
            "baseline_total_bytes": base_total,
            "delta_pct": delta_pct,
            "violations": violations,
            "notes": spec.get("notes", ""),
        }

    return {
        "schema_version": 1,
        "generated_at_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "threshold_pct": default_thresh,
        "passed": passed,
        "summary": counts,
        "binaries": rows,
    }


def _fmt_bytes(n: Optional[int]) -> str:
    if n is None:
        return "—"
    if n >= 1024 * 1024:
        return f"{n / (1024.0 * 1024.0):.2f} MiB"
    if n >= 1024:
        return f"{n / 1024.0:.1f} KiB"
    return f"{n} B"


def render_markdown(report: Mapping[str, Any]) -> str:
    """Render the binary size & bloat budget report as GitHub-Flavored Markdown."""
    summary = report.get("summary", {})
    thresh = report.get("threshold_pct", 5.0)
    overall = "PASS" if report.get("passed", True) else "FAIL"
    binaries = report.get("binaries", {})

    lines: List[str] = [
        "# SexOS ELF Binary Size & Bloat Budget Report",
        "",
        "> **Machine-generated by [`scripts/binary_size_budget.py`](../../scripts/binary_size_budget.py).**",
        "> Tracks `.text`, `.rodata`, `.data`, and total loaded section bytes (`total = .text + .rodata + .data`) against `docs/perf/binary_budgets.json`.",
        "",
        f"- **Overall Gate:** **{overall}** (regression threshold: `+{thresh:.1f}%`)",
        f"- **Summary:** `{summary.get('ok', 0)}` OK, `{summary.get('improved', 0)}` Improved, `{summary.get('over_budget', 0)}` Over Budget, `{summary.get('regression', 0)}` Regression, `{summary.get('missing', 0)}` Not Built",
        "",
        "| Binary | Category | `.text` | `.rodata` | `.data` | Total | Budget | Baseline Delta | Status |",
        "| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |",
    ]

    for name, row in binaries.items():
        delta = row.get("delta_pct")
        delta_s = f"{delta:+.2f}%" if delta is not None else "—"
        status = row.get("status", "UNKNOWN")
        status_md = {
            "OK": "PASS",
            "IMPROVED": "IMPROVED",
            "OVER_BUDGET": "**OVER BUDGET**",
            "REGRESSION": "**REGRESSION**",
            "MISSING": "*not built*",
        }.get(status, status)
        lines.append(
            f"| `{name}` | {row.get('category', 'app')} | "
            f"{_fmt_bytes(row.get('text_bytes'))} | "
            f"{_fmt_bytes(row.get('rodata_bytes'))} | "
            f"{_fmt_bytes(row.get('data_bytes'))} | "
            f"{_fmt_bytes(row.get('total_bytes'))} | "
            f"{_fmt_bytes(row.get('max_total_bytes'))} | "
            f"{delta_s} | {status_md} |"
        )

    violations_all = [
        (name, v)
        for name, row in binaries.items()
        for v in row.get("violations", [])
    ]
    if violations_all:
        lines.extend(["", "## Violations", ""])
        for name, v in violations_all:
            lines.append(f"- **`{name}`**: {v}")

    lines.append("")
    return "\n".join(lines)


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="SexOS ELF Binary Size & Bloat Budget Tracker")
    parser.add_argument("--budget", type=Path, default=DEFAULT_BUDGET_PATH, help="Path to declarative binary_budgets.json")
    parser.add_argument("--root", type=Path, default=ROOT, help="Repository root for resolving relative budget paths")
    parser.add_argument("--scan-dir", type=Path, action="append", default=[], help="Additional directory to scan for ELF binaries")
    parser.add_argument("--binary", type=Path, action="append", default=[], help="Explicit ELF binary path(s) to measure")
    parser.add_argument(
        "--backend",
        choices=("auto", "python", "llvm-size", "readelf", "size"),
        default="auto",
        help="ELF section size extraction backend (default: auto with pure-Python fallback)",
    )
    parser.add_argument("--compare-baseline", type=Path, help="Previous JSON report to compare against for regressions")
    parser.add_argument("--threshold-pct", type=float, default=None, help="Max allowed size growth %% before flagging regression (default: from budget JSON, 5.0)")
    parser.add_argument("--strict-missing", action="store_true", help="Fail if any budgeted binary is missing")
    parser.add_argument("--fail-on-regression", action="store_true", help="Exit 1 if any binary exceeds budget or regresses past threshold")
    parser.add_argument("--json-out", type=Path, help="Write structured JSON report to this path")
    parser.add_argument("--markdown-out", type=Path, help="Write Markdown summary table to this path")
    args = parser.parse_args(argv)

    budget = json.loads(args.budget.read_text()) if args.budget.exists() else {"binaries": {}}
    baseline_report = json.loads(args.compare_baseline.read_text()) if args.compare_baseline else None

    discovered = discover_elf_binaries(
        budget=budget,
        root=args.root,
        scan_dirs=args.scan_dir,
        extra_binaries=args.binary,
    )
    measured: Dict[str, BinarySizes] = {}
    for name, bin_path in discovered.items():
        measured[name] = measure_elf_binary(bin_path, backend=args.backend)

    report = evaluate_budgets(
        budget=budget,
        measured=measured,
        baseline_report=baseline_report,
        threshold_pct=args.threshold_pct,
        strict_missing=args.strict_missing,
    )

    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2) + "\n")

    md = render_markdown(report)
    if args.markdown_out:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_out.write_text(md)

    if not args.json_out and not args.markdown_out:
        print(md)

    if args.fail_on_regression and not report["passed"]:
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
