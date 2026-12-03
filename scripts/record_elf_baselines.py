#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Real ELF64 Baseline Recorder & SharedFontPool Font-Embed Verifier for SexOS.

Compiles representative SexOS release ELFs (`x86_64-sex.json` / `x86_64-sex-app.json`)
and/or scans already-built ELF64 artifacts, parses ELF64 section headers in pure Python
(`.text`, `.rodata`, `.data`, `.bss`, `file_size`), scans for embedded TrueType/OpenType
SFNT magic (`0x00010000` / `OTTO`) to verify `SharedFontPool` font-embed absence,
compares actual sizes against `docs/perf/binary_budgets.json`, and emits both JSON
and Markdown baseline reports.
"""
from __future__ import annotations

import argparse
import json
import os
import struct
import subprocess
import sys
import time
from dataclasses import asdict, dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Mapping, Optional, Sequence, Tuple, Union

SCRIPT_DIR = Path(__file__).resolve().parent
ROOT = SCRIPT_DIR.parent
DEFAULT_BUDGETS_PATH = ROOT / "docs/perf/binary_budgets.json"
DEFAULT_JSON_OUT = ROOT / "docs/perf/elf_baselines_w29.json"
DEFAULT_MARKDOWN_OUT = ROOT / "docs/perf/ELF_BASELINES_W29.md"

ELF_MAGIC = b"\x7fELF"
ELFCLASS64 = 2
ELFDATA2LSB = 1
ELFDATA2MSB = 2
SHF_ALLOC = 0x2
SHT_NOBITS = 8

TTF_MAGIC_TRUETYPE = b"\x00\x01\x00\x00"
TTF_MAGIC_OTTO = b"OTTO"
SFNT_MAGICS: Tuple[Tuple[bytes, str], ...] = (
    (TTF_MAGIC_TRUETYPE, "0x00010000"),
    (TTF_MAGIC_OTTO, "OTTO"),
)


class Elf64ParseError(ValueError):
    """Raised when a file is not a valid ELF64 binary or has corrupt headers."""


@dataclass(frozen=True)
class BuildTargetSpec:
    name: str
    target_json: str
    manifest_path: Optional[str] = None
    package: Optional[str] = None
    extra_rustflags: str = ""
    artifact_relpath: str = ""
    is_kernel: bool = False


# Representative SexOS release build specifications aligned with sexos_build_spec.toml.
BUILD_TARGETS: Dict[str, BuildTargetSpec] = {
    "sex-kernel": BuildTargetSpec(
        name="sex-kernel",
        target_json="x86_64-sex.json",
        package="sex-kernel",
        extra_rustflags="-C link-arg=-Tkernel/linker.ld",
        artifact_relpath="target/x86_64-sex/release/sex-kernel",
        is_kernel=True,
    ),
    "sexbell": BuildTargetSpec(
        name="sexbell",
        target_json="x86_64-sex.json",
        manifest_path="servers/sexbell/Cargo.toml",
        artifact_relpath="target/x86_64-sex/release/sexbell",
    ),
    "sexinput": BuildTargetSpec(
        name="sexinput",
        target_json="x86_64-sex.json",
        manifest_path="servers/sexinput/Cargo.toml",
        artifact_relpath="target/x86_64-sex/release/sexinput",
    ),
    "silkbar": BuildTargetSpec(
        name="silkbar",
        target_json="x86_64-sex.json",
        manifest_path="servers/silkbar/Cargo.toml",
        artifact_relpath="target/x86_64-sex/release/silkbar",
    ),
    "linen": BuildTargetSpec(
        name="linen",
        target_json="x86_64-sex.json",
        manifest_path="servers/linen/Cargo.toml",
        artifact_relpath="target/x86_64-sex/release/linen",
    ),
    "silk-shell": BuildTargetSpec(
        name="silk-shell",
        target_json="x86_64-sex.json",
        manifest_path="servers/silk-shell/Cargo.toml",
        artifact_relpath="target/x86_64-sex/release/silk-shell",
    ),
    "sexdisplay": BuildTargetSpec(
        name="sexdisplay",
        target_json="x86_64-sex.json",
        manifest_path="servers/sexdisplay/Cargo.toml",
        artifact_relpath="target/x86_64-sex/release/sexdisplay",
    ),
    "sexfiles": BuildTargetSpec(
        name="sexfiles",
        target_json="x86_64-sex.json",
        manifest_path="servers/sexfiles/Cargo.toml",
        extra_rustflags="--cfg aes_force_soft --cfg polyval_force_soft --cfg chacha20_force_soft --cfg poly1305_force_soft",
        artifact_relpath="target/x86_64-sex/release/sexfiles",
    ),
    "sexdrive": BuildTargetSpec(
        name="sexdrive",
        target_json="x86_64-sex.json",
        manifest_path="apps/sexdrive/Cargo.toml",
        artifact_relpath="target/x86_64-sex/release/sexdrive",
    ),
    "sext": BuildTargetSpec(
        name="sext",
        target_json="x86_64-sex.json",
        manifest_path="servers/sext/Cargo.toml",
        artifact_relpath="target/x86_64-sex/release/sext",
    ),
    "sexacpi": BuildTargetSpec(
        name="sexacpi",
        target_json="x86_64-sex.json",
        manifest_path="servers/sexacpi/Cargo.toml",
        artifact_relpath="target/x86_64-sex/release/sexacpi",
    ),
    "sexstore": BuildTargetSpec(
        name="sexstore",
        target_json="x86_64-sex.json",
        manifest_path="servers/sexstore/Cargo.toml",
        artifact_relpath="target/x86_64-sex/release/sexstore",
    ),
    "jot": BuildTargetSpec(
        name="jot",
        target_json="x86_64-sex-app.json",
        manifest_path="apps/jot/Cargo.toml",
        artifact_relpath="target/x86_64-sex-app/release/jot",
    ),
    "files": BuildTargetSpec(
        name="files",
        target_json="x86_64-sex-app.json",
        manifest_path="apps/files/Cargo.toml",
        artifact_relpath="target/x86_64-sex-app/release/files",
    ),
    "settings": BuildTargetSpec(
        name="settings",
        target_json="x86_64-sex-app.json",
        manifest_path="apps/settings/Cargo.toml",
        artifact_relpath="target/x86_64-sex-app/release/settings",
    ),
    "tether": BuildTargetSpec(
        name="tether",
        target_json="x86_64-sex-app.json",
        manifest_path="apps/tether/Cargo.toml",
        artifact_relpath="target/x86_64-sex-app/release/tether",
    ),
    "brootlite": BuildTargetSpec(
        name="brootlite",
        target_json="x86_64-sex-app.json",
        manifest_path="apps/brootlite/Cargo.toml",
        artifact_relpath="target/x86_64-sex-app/release/brootlite",
    ),
    "store": BuildTargetSpec(
        name="store",
        target_json="x86_64-sex-app.json",
        manifest_path="apps/store/Cargo.toml",
        artifact_relpath="target/x86_64-sex-app/release/store",
    ),
    "bench": BuildTargetSpec(
        name="bench",
        target_json="x86_64-sex-app.json",
        manifest_path="apps/bench/Cargo.toml",
        artifact_relpath="target/x86_64-sex-app/release/bench",
    ),
}

DEFAULT_BUILD_TARGETS: Tuple[str, ...] = (
    "sexbell",
    "sexinput",
    "silkbar",
    "linen",
    "silk-shell",
    "sexdisplay",
    "settings",
    "tether",
)

# Authorized SharedFontPool host binaries that legitimately own the canonical OS font bundle.
SHARED_FONT_POOL_HOSTS = frozenset({"sexdisplay"})


@dataclass(frozen=True)
class Elf64SectionReport:
    name: str
    path: str
    text: int
    rodata: int
    data: int
    bss: int
    other_alloc: int
    total_loaded: int
    file_size: int
    has_embedded_ttf_magic: bool
    embedded_ttf_matches: List[Dict[str, Any]] = field(default_factory=list)
    section_count: int = 0

    def to_dict(self) -> Dict[str, Any]:
        return asdict(self)


def _is_printable_sfnt_tag(tag: bytes) -> bool:
    return len(tag) == 4 and all(0x20 <= b <= 0x7E for b in tag)


def detect_embedded_ttf_magic(raw: bytes) -> List[Dict[str, Any]]:
    """Scan raw binary bytes for embedded TrueType (`0x00010000`) or OpenType (`OTTO`) SFNT tables.

    Validates the 12-byte OpenType SFNT offset-table invariants (`numTables`,
    `searchRange`, `entrySelector`, `rangeShift`) plus the first table-directory
    ASCII tag so random binary data does not trigger false positives.
    """
    matches: List[Dict[str, Any]] = []
    n = len(raw)
    for magic, label in SFNT_MAGICS:
        pos = 0
        while True:
            idx = raw.find(magic, pos)
            if idx == -1:
                break
            pos = idx + 1
            if idx + 12 > n:
                break
            num_tables, search_range, entry_selector, range_shift = struct.unpack_from(">HHHH", raw, idx + 4)
            if not (4 <= num_tables <= 128):
                continue
            expected_selector = num_tables.bit_length() - 1
            expected_search_range = (1 << expected_selector) * 16
            expected_range_shift = num_tables * 16 - expected_search_range
            if (
                entry_selector != expected_selector
                or search_range != expected_search_range
                or range_shift != expected_range_shift
            ):
                continue
            table_dir_end = idx + 12 + num_tables * 16
            if table_dir_end > n:
                continue
            first_tag = raw[idx + 12 : idx + 16]
            if not _is_printable_sfnt_tag(first_tag):
                continue
            matches.append(
                {
                    "offset": idx,
                    "magic": label,
                    "num_tables": num_tables,
                    "first_tag": first_tag.decode("ascii"),
                }
            )
    matches.sort(key=lambda m: m["offset"])
    return matches


def _classify_elf_section(
    sec_name: str,
    counts: Dict[str, int],
    sh_size: int,
    *,
    is_alloc: bool,
    is_nobits: bool,
) -> None:
    if sh_size <= 0:
        return
    if sec_name == ".text" or sec_name.startswith(".text."):
        counts["text"] += sh_size
    elif sec_name == ".rodata" or sec_name.startswith(".rodata."):
        counts["rodata"] += sh_size
    elif (
        sec_name in (".data", ".sdata")
        or sec_name.startswith(".data.")
        or sec_name.startswith(".sdata.")
    ):
        counts["data"] += sh_size
    elif (
        sec_name in (".bss", ".sbss")
        or sec_name.startswith(".bss.")
        or sec_name.startswith(".sbss.")
    ):
        counts["bss"] += sh_size
    elif is_alloc and not is_nobits:
        counts["other_alloc"] += sh_size


def parse_elf64_sections(path: Union[Path, str]) -> Elf64SectionReport:
    """Pure-Python ELF64 section header parser and TrueType/OpenType embed scanner."""
    elf_path = Path(path)
    if not elf_path.is_file():
        raise FileNotFoundError(f"ELF64 binary not found: {elf_path}")

    raw = elf_path.read_bytes()
    file_size = len(raw)
    if file_size < 64 or raw[:4] != ELF_MAGIC:
        raise Elf64ParseError(f"{elf_path}: not a valid ELF64 binary (bad magic or truncated header)")

    ei_class = raw[4]
    if ei_class != ELFCLASS64:
        raise Elf64ParseError(f"{elf_path}: unsupported ELF class {ei_class} (expected ELFCLASS64=2)")

    ei_data = raw[5]
    if ei_data == ELFDATA2LSB:
        endian = "<"
    elif ei_data == ELFDATA2MSB:
        endian = ">"
    else:
        raise Elf64ParseError(f"{elf_path}: unsupported ELF endianness {ei_data}")

    (e_shoff,) = struct.unpack_from(f"{endian}Q", raw, 40)
    e_shentsize, e_shnum, e_shstrndx = struct.unpack_from(f"{endian}HHH", raw, 58)

    ttf_matches = detect_embedded_ttf_magic(raw)
    has_ttf = len(ttf_matches) > 0

    if e_shoff == 0 or e_shnum == 0:
        return Elf64SectionReport(
            name=elf_path.name,
            path=str(elf_path),
            text=0,
            rodata=0,
            data=0,
            bss=0,
            other_alloc=0,
            total_loaded=0,
            file_size=file_size,
            has_embedded_ttf_magic=has_ttf,
            embedded_ttf_matches=ttf_matches,
            section_count=0,
        )

    if e_shentsize < 64:
        raise Elf64ParseError(f"{elf_path}: invalid ELF64 section header entry size {e_shentsize}")

    sh_table_end = e_shoff + e_shnum * e_shentsize
    if sh_table_end > file_size:
        raise Elf64ParseError(f"{elf_path}: section header table extends past EOF")

    sh_fmt = f"{endian}IIQQQQIIQQ"
    sections: List[Tuple[int, int, int, int, int]] = []
    for i in range(e_shnum):
        off = e_shoff + i * e_shentsize
        sh_name, sh_type, sh_flags, _sh_addr, sh_offset, sh_size = struct.unpack_from(sh_fmt, raw, off)[:6]
        sections.append((sh_name, sh_type, sh_flags, sh_offset, sh_size))

    if e_shstrndx >= len(sections):
        raise Elf64ParseError(f"{elf_path}: invalid e_shstrndx {e_shstrndx} (shnum={e_shnum})")

    _, _, _, strtab_off, strtab_size = sections[e_shstrndx]
    if strtab_off + strtab_size > file_size:
        raise Elf64ParseError(f"{elf_path}: .shstrtab extends past EOF")
    strtab = raw[strtab_off : strtab_off + strtab_size]

    counts = {"text": 0, "rodata": 0, "data": 0, "bss": 0, "other_alloc": 0}
    for sh_name, sh_type, sh_flags, _sh_offset, sh_size in sections:
        if sh_name >= len(strtab):
            continue
        nul = strtab.find(b"\x00", sh_name)
        sec_name = strtab[sh_name : nul if nul != -1 else len(strtab)].decode("utf-8", errors="replace")
        _classify_elf_section(
            sec_name,
            counts,
            int(sh_size),
            is_alloc=bool(sh_flags & SHF_ALLOC),
            is_nobits=(sh_type == SHT_NOBITS),
        )

    total_loaded = counts["text"] + counts["rodata"] + counts["data"]
    return Elf64SectionReport(
        name=elf_path.name,
        path=str(elf_path),
        text=counts["text"],
        rodata=counts["rodata"],
        data=counts["data"],
        bss=counts["bss"],
        other_alloc=counts["other_alloc"],
        total_loaded=total_loaded,
        file_size=file_size,
        has_embedded_ttf_magic=has_ttf,
        embedded_ttf_matches=ttf_matches,
        section_count=e_shnum,
    )


def is_elf64_file(path: Path) -> bool:
    if not path.is_file():
        return False
    try:
        with path.open("rb") as f:
            hdr = f.read(5)
        return len(hdr) == 5 and hdr[:4] == ELF_MAGIC and hdr[4] == ELFCLASS64
    except OSError:
        return False


def build_release_target(spec: BuildTargetSpec, root: Path) -> Tuple[Path, float]:
    """Compile a single SexOS release ELF using cargo build --release."""
    env = os.environ.copy()
    if spec.is_kernel:
        rustflags = spec.extra_rustflags.strip()
    else:
        base_flags = "-C relocation-model=pic -C link-arg=-pie"
        rustflags = f"{base_flags} {spec.extra_rustflags}".strip()
    if rustflags:
        env["RUSTFLAGS"] = rustflags

    cmd: List[str] = [
        "cargo",
        "build",
        "--locked",
        "-Z",
        "build-std=core,compiler_builtins,alloc",
        "-Z",
        "build-std-features=compiler-builtins-mem",
    ]
    if spec.package:
        cmd.extend(["--package", spec.package])
    elif spec.manifest_path:
        cmd.extend(["--manifest-path", str(root / spec.manifest_path)])
    else:
        raise ValueError(f"Build target {spec.name} has neither package nor manifest_path")

    cmd.extend(["--target", str(root / spec.target_json), "--release"])

    t0 = time.monotonic()
    proc = subprocess.run(cmd, cwd=str(root), env=env, capture_output=True, text=True, check=False)
    elapsed = round(time.monotonic() - t0, 2)
    if proc.returncode != 0:
        tail = "\n".join((proc.stderr or proc.stdout).splitlines()[-25:])
        raise RuntimeError(f"cargo build failed for {spec.name} (rc={proc.returncode}):\n{tail}")

    artifact = root / spec.artifact_relpath
    if not artifact.is_file():
        raise FileNotFoundError(f"Expected ELF artifact missing after build: {artifact}")
    return artifact, elapsed


def discover_elf64_artifacts(
    budgets: Mapping[str, Any],
    root: Path,
    scan_dirs: Sequence[Path] = (),
    explicit_paths: Mapping[str, Path] = (),
) -> Dict[str, Path]:
    """Locate ELF64 artifacts from explicit builds, scan dirs, and budget candidate paths."""
    found: Dict[str, Path] = {}
    for name, p in explicit_paths.items():
        if is_elf64_file(p):
            found[name] = p

    binaries_cfg = budgets.get("binaries", {})
    for name, spec in binaries_cfg.items():
        if name in found:
            continue
        for rel in spec.get("paths", ()):
            cand = Path(rel)
            if not cand.is_absolute():
                cand = root / cand
            if is_elf64_file(cand):
                found[name] = cand
                break

    # Map alternate binary filenames (e.g., qupid -> play) back to canonical budget name.
    alias_to_budget: Dict[str, str] = {}
    for name, spec in binaries_cfg.items():
        for rel in spec.get("paths", ()):
            alias_to_budget.setdefault(Path(rel).name, name)

    for d in scan_dirs:
        if not d.is_dir():
            continue
        for entry in sorted(d.iterdir()):
            if not entry.is_file():
                continue
            if entry.suffix in (".d", ".rlib", ".rmeta", ".o", ".a", ".so"):
                continue
            canonical = alias_to_budget.get(entry.name, entry.name)
            if canonical in found:
                continue
            if is_elf64_file(entry):
                found[canonical] = entry

    return found


def evaluate_baselines(
    budgets: Mapping[str, Any],
    measured: Mapping[str, Elf64SectionReport],
    *,
    build_times_sec: Optional[Mapping[str, float]] = None,
    root: Optional[Path] = None,
) -> Dict[str, Any]:
    """Compare measured ELF64 binaries against `binary_budgets.json` and check TTF absence."""
    categories = budgets.get("categories", {})
    budget_bins = budgets.get("binaries", {})
    build_times = build_times_sec or {}

    results: Dict[str, Dict[str, Any]] = {}
    pass_count = 0
    fail_count = 0
    embedded_ttf_count = 0
    font_pool_host_count = 0

    for name in sorted(measured.keys()):
        sec = measured[name]
        spec = budget_bins.get(name, {})
        cat = spec.get("category", "app")
        cat_default = categories.get(cat, {}).get("default_max_total_bytes")
        budget_max_total = spec.get("max_total_bytes", cat_default)
        budget_max_text = spec.get("max_text_bytes")
        budget_max_rodata = spec.get("max_rodata_bytes")
        budget_max_data = spec.get("max_data_bytes")

        violations: List[str] = []
        margin_bytes: Optional[int] = None
        margin_pct: Optional[float] = None
        utilization_pct: Optional[float] = None

        if budget_max_total is not None and int(budget_max_total) > 0:
            cap = int(budget_max_total)
            margin_bytes = cap - sec.file_size
            margin_pct = round((margin_bytes / float(cap)) * 100.0, 2)
            utilization_pct = round((sec.file_size / float(cap)) * 100.0, 2)
            if sec.file_size > cap:
                violations.append(f"file_size {sec.file_size:,} B > budget {cap:,} B")

        if budget_max_text is not None and sec.text > int(budget_max_text):
            violations.append(f".text {sec.text:,} B > budget {int(budget_max_text):,} B")
        if budget_max_rodata is not None and sec.rodata > int(budget_max_rodata):
            violations.append(f".rodata {sec.rodata:,} B > budget {int(budget_max_rodata):,} B")
        if budget_max_data is not None and sec.data > int(budget_max_data):
            violations.append(f".data {sec.data:,} B > budget {int(budget_max_data):,} B")

        is_font_pool_host = name in SHARED_FONT_POOL_HOSTS
        if is_font_pool_host:
            font_pool_host_count += 1
        shared_font_pool_clean = True
        if sec.has_embedded_ttf_magic and not is_font_pool_host:
            embedded_ttf_count += 1
            shared_font_pool_clean = False
            violations.append(
                f"embedded TTF/OTF SFNT magic detected ({len(sec.embedded_ttf_matches)} match(es))"
            )

        status = "PASS" if not violations else "FAIL"
        if status == "PASS":
            pass_count += 1
        else:
            fail_count += 1

        rel_path = sec.path
        if root is not None:
            try:
                rel_path = str(Path(sec.path).resolve().relative_to(root.resolve()))
            except ValueError:
                rel_path = sec.path

        target_triple = "unknown"
        if "x86_64-sex-app" in rel_path:
            target_triple = "x86_64-sex-app.json"
        elif "x86_64-sex-std" in rel_path:
            target_triple = "x86_64-sex-std.json"
        elif "x86_64-sex" in rel_path:
            target_triple = "x86_64-sex.json"

        results[name] = {
            "name": name,
            "category": cat,
            "target": target_triple,
            "path": rel_path,
            "text_bytes": sec.text,
            "rodata_bytes": sec.rodata,
            "data_bytes": sec.data,
            "bss_bytes": sec.bss,
            "other_alloc_bytes": sec.other_alloc,
            "total_loaded_bytes": sec.total_loaded,
            "file_size_bytes": sec.file_size,
            "section_count": sec.section_count,
            "budget_max_total_bytes": budget_max_total,
            "budget_max_text_bytes": budget_max_text,
            "budget_max_rodata_bytes": budget_max_rodata,
            "budget_max_data_bytes": budget_max_data,
            "margin_bytes": margin_bytes,
            "margin_pct": margin_pct,
            "utilization_pct": utilization_pct,
            "font_pool_role": "host" if is_font_pool_host else "client",
            "has_embedded_ttf_magic": sec.has_embedded_ttf_magic,
            "embedded_ttf_matches": sec.embedded_ttf_matches,
            "shared_font_pool_clean": shared_font_pool_clean,
            "status": status,
            "violations": violations,
            "build_time_sec": build_times.get(name),
            "notes": spec.get("notes", ""),
        }

    unmeasured = sorted(name for name in budget_bins.keys() if name not in results)
    all_passed = fail_count == 0 and len(results) > 0

    return {
        "schema_version": 1,
        "wave": "W29-L1",
        "generated_at_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "summary": {
            "measured_count": len(results),
            "budgeted_total_count": len(budget_bins),
            "unmeasured_count": len(unmeasured),
            "pass_count": pass_count,
            "fail_count": fail_count,
            "embedded_ttf_count": embedded_ttf_count,
            "font_pool_host_count": font_pool_host_count,
            "all_passed": all_passed,
            "all_font_pool_clean": embedded_ttf_count == 0,
        },
        "binaries": results,
        "unmeasured_budgeted_binaries": unmeasured,
    }


def _fmt_bytes(n: Optional[int]) -> str:
    if n is None:
        return "—"
    if n >= 1024 * 1024:
        return f"{n / (1024.0 * 1024.0):.2f} MiB"
    if n >= 1024:
        return f"{n / 1024.0:.1f} KiB"
    return f"{n} B"


def render_markdown_report(report: Mapping[str, Any]) -> str:
    """Render the W29 real ELF64 baseline report as GitHub-Flavored Markdown."""
    summary = report.get("summary", {})
    binaries = report.get("binaries", {})
    unmeasured = report.get("unmeasured_budgeted_binaries", [])
    overall = "PASS" if summary.get("all_passed", False) else "FAIL"
    font_clean = "VERIFIED CLEAN (0 embedded TTF/OTF)" if summary.get("all_font_pool_clean", False) else (
        f"VIOLATION ({summary.get('embedded_ttf_count', 0)} embedded TTF/OTF)"
    )

    lines: List[str] = [
        "# SexOS Real ELF64 Binary Baselines (Wave 29)",
        "",
        "> **Machine-generated by [`scripts/record_elf_baselines.py`](../../scripts/record_elf_baselines.py).**",
        "> Measures compiled release ELF64 artifacts using a pure-Python ELF64 section header parser against [`docs/perf/binary_budgets.json`](./binary_budgets.json) and verifies `SharedFontPool` font-embed absence (`0x00010000` / `OTTO` SFNT scan).",
        "",
        f"- **Generated (UTC):** `{report.get('generated_at_utc', 'unknown')}`",
        f"- **Overall Budget Gate:** **{overall}** (`{summary.get('pass_count', 0)}` PASS, `{summary.get('fail_count', 0)}` FAIL across `{summary.get('measured_count', 0)}` measured / `{summary.get('budgeted_total_count', 0)}` budgeted binaries)",
        f"- **SharedFontPool Font-Embed Check:** **{font_clean}**",
        "",
        "## Measured Release ELF64 Artifacts",
        "",
        "| Binary | Category | Target | `.text` | `.rodata` | `.data` | `.bss` | File Size | Budget | Margin % | TTF Magic | Status |",
        "| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |",
    ]

    for name, row in binaries.items():
        margin = row.get("margin_pct")
        margin_s = f"{margin:+.2f}%" if margin is not None else "—"
        match_count = len(row.get("embedded_ttf_matches", []))
        if row.get("font_pool_role") == "host" and row.get("has_embedded_ttf_magic"):
            ttf_s = f"host ({match_count} SFNT)"
        elif row.get("has_embedded_ttf_magic"):
            ttf_s = f"FOUND ({match_count})"
        else:
            ttf_s = "none"
        status_s = "**PASS**" if row.get("status") == "PASS" else "**FAIL**"
        lines.append(
            f"| `{name}` | {row.get('category', 'app')} | `{row.get('target', 'unknown')}` | "
            f"{_fmt_bytes(row.get('text_bytes'))} | "
            f"{_fmt_bytes(row.get('rodata_bytes'))} | "
            f"{_fmt_bytes(row.get('data_bytes'))} | "
            f"{_fmt_bytes(row.get('bss_bytes'))} | "
            f"{_fmt_bytes(row.get('file_size_bytes'))} | "
            f"{_fmt_bytes(row.get('budget_max_total_bytes'))} | "
            f"{margin_s} | {ttf_s} | {status_s} |"
        )

    lines.extend(
        [
            "",
            "## Exact Byte Measurements",
            "",
            "| Binary | `.text` (B) | `.rodata` (B) | `.data` (B) | `.bss` (B) | File Size (B) | Budget (B) | Margin (B) |",
            "| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
        ]
    )
    for name, row in binaries.items():
        budget_b = row.get("budget_max_total_bytes")
        margin_b = row.get("margin_bytes")
        lines.append(
            f"| `{name}` | {row.get('text_bytes', 0):,} | {row.get('rodata_bytes', 0):,} | "
            f"{row.get('data_bytes', 0):,} | {row.get('bss_bytes', 0):,} | "
            f"{row.get('file_size_bytes', 0):,} | "
            f"{f'{budget_b:,}' if budget_b is not None else '—'} | "
            f"{f'{margin_b:+,}' if margin_b is not None else '—'} |"
        )

    violations_all = [
        (name, v) for name, row in binaries.items() for v in row.get("violations", [])
    ]
    if violations_all:
        lines.extend(["", "## Violations", ""])
        for name, v in violations_all:
            lines.append(f"- **`{name}`**: {v}")

    lines.extend(
        [
            "",
            "## SharedFontPool Font-Embed Absence Proof",
            "",
            "Every measured ELF64 artifact was scanned end-to-end for valid TrueType (`0x00010000`) and OpenType CFF (`OTTO`) SFNT offset tables (`numTables` in `[4, 128]`, exact `searchRange`/`entrySelector`/`rangeShift` invariants, and printable ASCII table directory tags).",
            f"- **Measured ELFs Scanned:** `{summary.get('measured_count', 0)}`",
            f"- **Authorized SharedFontPool Hosts (`sexdisplay`):** `{summary.get('font_pool_host_count', 0)}`",
            f"- **Unauthorized Client/Server TTF/OTF Embeds:** `{summary.get('embedded_ttf_count', 0)}`",
            "",
        ]
    )

    if unmeasured:
        lines.extend(
            [
                "## Unmeasured Budgeted Binaries",
                "",
                f"The remaining `{len(unmeasured)}` budgeted binaries in `docs/perf/binary_budgets.json` were not built in this baseline pass:",
                "",
                ", ".join(f"`{name}`" for name in unmeasured),
                "",
            ]
        )

    return "\n".join(lines)


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(
        description="Compile and/or scan real SexOS release ELF64 artifacts and record size baselines."
    )
    parser.add_argument(
        "--build",
        action="store_true",
        help="Compile representative SexOS release ELFs using cargo build --release",
    )
    parser.add_argument(
        "--targets",
        type=str,
        default=",".join(DEFAULT_BUILD_TARGETS),
        help="Comma-separated list of target names to build when --build is specified",
    )
    parser.add_argument(
        "--scan-dir",
        type=Path,
        action="append",
        default=[],
        help="Directory to scan for already-built ELF64 artifacts (repeatable)",
    )
    parser.add_argument(
        "--budgets",
        type=Path,
        default=DEFAULT_BUDGETS_PATH,
        help="Path to docs/perf/binary_budgets.json",
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=ROOT,
        help="Repository root directory",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        default=None,
        help="Output path for JSON baseline report (e.g. docs/perf/elf_baselines_w29.json)",
    )
    parser.add_argument(
        "--markdown-out",
        type=Path,
        default=None,
        help="Output path for Markdown baseline report (e.g. docs/perf/ELF_BASELINES_W29.md)",
    )
    parser.add_argument(
        "--fail-on-budget",
        action="store_true",
        help="Exit 1 if any measured binary exceeds budget or embeds TTF/OTF fonts",
    )
    args = parser.parse_args(argv)

    budgets = json.loads(args.budgets.read_text()) if args.budgets.exists() else {"binaries": {}}
    explicit_built: Dict[str, Path] = {}
    build_times: Dict[str, float] = {}

    if args.build:
        target_names = [t.strip() for t in args.targets.split(",") if t.strip()]
        for tname in target_names:
            spec = BUILD_TARGETS.get(tname)
            if spec is None:
                print(f"[ERROR] unknown build target: {tname}", file=sys.stderr)
                return 2
            print(f"[build] compiling {spec.name} ({spec.target_json}) ...", flush=True)
            artifact, elapsed = build_release_target(spec, args.root)
            explicit_built[spec.name] = artifact
            build_times[spec.name] = elapsed
            print(f"[build] {spec.name}: {artifact.stat().st_size:,} B ({elapsed:.2f}s)", flush=True)

    discovered = discover_elf64_artifacts(
        budgets=budgets,
        root=args.root,
        scan_dirs=args.scan_dir,
        explicit_paths=explicit_built,
    )

    measured: Dict[str, Elf64SectionReport] = {}
    for name, bin_path in discovered.items():
        measured[name] = parse_elf64_sections(bin_path)

    report = evaluate_baselines(
        budgets=budgets,
        measured=measured,
        build_times_sec=build_times,
        root=args.root,
    )

    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2) + "\n")

    md = render_markdown_report(report)
    if args.markdown_out:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_out.write_text(md)

    if not args.json_out and not args.markdown_out:
        print(md)

    if args.fail_on_budget and not report["summary"]["all_passed"]:
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
