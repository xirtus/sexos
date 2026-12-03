#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""SexOS Resource & Architecture Efficiency Auditor.

Stdlib-only CLI tool that audits architectural leanness and resource efficiency
directly from the live repository:
  1. Server Monolith Decomposition Tracker:
     Measures `main.rs` line counts, total lines, module counts, and largest
     source files across the 8 core servers (`silk-shell`, `sexdisplay`,
     `sexnet`, `sexfiles`, `sexdrive`, `sexbell`, `sexinput`, `collar`),
     flagging monoliths > 10,000 lines (and watchlist files > 5,000 lines).
  2. Kernel Budget & Zero-Copy Adoption Inventory:
     Tracks `kernel/src/` non-blank Rust lines against the `24,700` line budget
     and inventories `#![no_std]`, zero-heap/zero-copy, SIMD/SWAR, and bounded
     cache/pool/ring modules across the core servers.
  3. Duplicated Static Font/Asset Audit:
     Scans `apps/*/Cargo.toml` and `apps/*/src/` for embedded `.ttf`/`.otf`
     `include_bytes!` bloat, bundled-font Cargo feature flags (`default_fonts`,
     `bundled-fonts`), and `sex-font` static font duplication to guide
     migration to `SharedFontPool`.

Outputs machine-readable JSON (`--json-out`) and executive Markdown
(`--markdown-out`, e.g. `docs/perf/EFFICIENCY_REPORT.md`).
"""
from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import tomllib
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Mapping, Optional, Sequence, Tuple

SCRIPT_DIR = Path(__file__).resolve().parent
DEFAULT_ROOT = SCRIPT_DIR.parent

CORE_SERVERS: Tuple[str, ...] = (
    "silk-shell",
    "sexdisplay",
    "sexnet",
    "sexfiles",
    "sexdrive",
    "sexbell",
    "sexinput",
    "collar",
)

DEFAULT_KERNEL_LINE_BUDGET = 24_700
DEFAULT_KERNEL_WARN_PCT = 95.0
DEFAULT_MONOLITH_THRESHOLD = 10_000
DEFAULT_WATCH_THRESHOLD = 5_000

STATUS_BADGE: Dict[str, str] = {
    "green": "GREEN",
    "warn": "WARN",
    "fail": "FAIL",
}

KERNEL_BUDGET_RE = re.compile(
    r"^\s*KERNEL_LINE_BUDGET\s*=\s*([0-9_]+)\b", re.MULTILINE
)
INCLUDE_BYTES_RE = re.compile(
    r'include_bytes!\s*\(\s*"([^"]+)"\s*\)', re.MULTILINE
)
FONT_EXTENSIONS: Tuple[str, ...] = (".ttf", ".otf", ".woff", ".woff2")
SEX_FONT_ASSET_EXTENSIONS: Tuple[str, ...] = (
    ".ttf",
    ".otf",
    ".woff",
    ".woff2",
    ".sxe",
    ".sxc",
)
BUNDLED_FONT_FEATURE_RE = re.compile(
    r'"(default_fonts|bundled[-_]fonts)"', re.IGNORECASE
)
SEX_FONT_DEP_RE = re.compile(r"^\s*sex-font\s*=", re.MULTILINE)

SIMD_MARKERS: Tuple[str, ...] = (
    "core::arch::x86_64",
    "std::arch::x86_64",
    "_mm256_",
    "_mm_",
    "target_feature(enable = \"avx2\")",
    "target_feature(enable = \"sse2\")",
    "target_feature(enable = \"ssse3\")",
    "is_x86_feature_detected!",
    "swar",
    "SWAR",
)
ZERO_COPY_MARKERS: Tuple[str, ...] = (
    "zero-copy",
    "zero_copy",
    "zero-heap",
    "zero_heap",
    "no heap",
    "no_alloc",
    "zero-allocation",
    "zero_allocation",
    "stack-only",
    "stack_only",
)
CACHE_FILENAME_TOKENS: Tuple[str, ...] = (
    "cache",
    "lru",
    "pool",
    "ring",
    "slab",
)


def rollup_status(statuses: Sequence[str]) -> str:
    """Roll up section statuses into overall status (green/warn/fail)."""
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


def _count_lines(path: Path) -> Tuple[int, int]:
    """Return (total_lines, non_blank_lines) for a text file."""
    total = 0
    non_blank = 0
    with path.open("r", encoding="utf-8", errors="replace") as handle:
        for line in handle:
            total += 1
            if line.strip():
                non_blank += 1
    return total, non_blank


def parse_kernel_budget_value(guardrails_path: Path) -> Optional[int]:
    """Extract KERNEL_LINE_BUDGET from test_kernel_design_guardrails.py."""
    if not guardrails_path.is_file():
        return None
    text = guardrails_path.read_text(encoding="utf-8", errors="replace")
    match = KERNEL_BUDGET_RE.search(text)
    if not match:
        return None
    return int(match.group(1).replace("_", ""))


def audit_server_monoliths(
    root: Path,
    servers: Sequence[str] = CORE_SERVERS,
    monolith_threshold: int = DEFAULT_MONOLITH_THRESHOLD,
    watch_threshold: int = DEFAULT_WATCH_THRESHOLD,
) -> Dict[str, Any]:
    """Audit core server main.rs line counts, module counts, and monolith files."""
    server_rows: List[Dict[str, Any]] = []
    monolith_files: List[Dict[str, Any]] = []
    watchlist_files: List[Dict[str, Any]] = []
    missing_servers: List[str] = []

    total_modules = 0
    total_lines = 0
    total_non_blank_lines = 0

    for name in servers:
        server_dir = root / "servers" / name
        src_dir = server_dir / "src"
        if not src_dir.is_dir():
            missing_servers.append(name)
            server_rows.append(
                {
                    "server": name,
                    "present": False,
                    "main_rs_lines": 0,
                    "main_rs_non_blank": 0,
                    "module_count": 0,
                    "total_lines": 0,
                    "total_non_blank": 0,
                    "largest_file": None,
                    "largest_file_lines": 0,
                    "monolith_files": [],
                    "watchlist_files": [],
                    "status": "warn",
                }
            )
            continue

        rs_files = sorted(src_dir.rglob("*.rs"))
        main_rs = src_dir / "main.rs"
        main_lines, main_non_blank = (
            _count_lines(main_rs) if main_rs.is_file() else (0, 0)
        )

        srv_total_lines = 0
        srv_non_blank = 0
        largest_rel: Optional[str] = None
        largest_lines = 0
        srv_monoliths: List[Dict[str, Any]] = []
        srv_watchlist: List[Dict[str, Any]] = []

        for rs_file in rs_files:
            lines, non_blank = _count_lines(rs_file)
            srv_total_lines += lines
            srv_non_blank += non_blank
            rel_from_root = rs_file.relative_to(root).as_posix()
            rel_from_server = rs_file.relative_to(server_dir).as_posix()
            if lines > largest_lines:
                largest_lines = lines
                largest_rel = rel_from_server
            if lines > monolith_threshold:
                entry = {
                    "server": name,
                    "path": rel_from_root,
                    "lines": lines,
                    "non_blank_lines": non_blank,
                }
                srv_monoliths.append(entry)
                monolith_files.append(entry)
            elif lines > watch_threshold:
                entry = {
                    "server": name,
                    "path": rel_from_root,
                    "lines": lines,
                    "non_blank_lines": non_blank,
                }
                srv_watchlist.append(entry)
                watchlist_files.append(entry)

        total_modules += len(rs_files)
        total_lines += srv_total_lines
        total_non_blank_lines += srv_non_blank

        if srv_monoliths:
            srv_status = "fail"
        elif srv_watchlist:
            srv_status = "warn"
        else:
            srv_status = "green"

        server_rows.append(
            {
                "server": name,
                "present": True,
                "main_rs_lines": main_lines,
                "main_rs_non_blank": main_non_blank,
                "module_count": len(rs_files),
                "total_lines": srv_total_lines,
                "total_non_blank": srv_non_blank,
                "largest_file": largest_rel,
                "largest_file_lines": largest_lines,
                "monolith_files": srv_monoliths,
                "watchlist_files": srv_watchlist,
                "status": srv_status,
            }
        )

    monolith_files.sort(key=lambda item: (-item["lines"], item["path"]))
    watchlist_files.sort(key=lambda item: (-item["lines"], item["path"]))

    if monolith_files:
        status = "fail"
        summary = (
            f"{len(monolith_files)} monolith file(s) > {monolith_threshold:,} lines; "
            f"{len(watchlist_files)} watchlist file(s) > {watch_threshold:,} lines"
        )
    elif watchlist_files or missing_servers:
        status = "warn"
        parts = [
            f"0 monoliths > {monolith_threshold:,} lines",
            f"{len(watchlist_files)} watchlist file(s) > {watch_threshold:,} lines",
        ]
        if missing_servers:
            parts.append(f"{len(missing_servers)} missing server(s)")
        summary = "; ".join(parts)
    else:
        status = "green"
        summary = (
            f"All {len(server_rows)} core servers decomposed "
            f"(0 files > {watch_threshold:,} lines across {total_modules} modules)"
        )

    return {
        "status": status,
        "summary": summary,
        "monolith_threshold": monolith_threshold,
        "watch_threshold": watch_threshold,
        "servers": server_rows,
        "monolith_files": monolith_files,
        "watchlist_files": watchlist_files,
        "missing_servers": missing_servers,
        "totals": {
            "servers_audited": len(server_rows),
            "servers_present": len(server_rows) - len(missing_servers),
            "module_count": total_modules,
            "total_lines": total_lines,
            "total_non_blank": total_non_blank_lines,
            "monolith_count": len(monolith_files),
            "watchlist_count": len(watchlist_files),
        },
    }


def audit_kernel_and_zero_copy(
    root: Path,
    servers: Sequence[str] = CORE_SERVERS,
    kernel_budget: Optional[int] = None,
    warn_utilization_pct: float = DEFAULT_KERNEL_WARN_PCT,
) -> Dict[str, Any]:
    """Audit kernel/src line budget and core server no_std/zero-copy/SIMD/cache inventory."""
    guardrails_path = root / "scripts/tests/test_kernel_design_guardrails.py"
    parsed_budget = parse_kernel_budget_value(guardrails_path)
    budget = (
        kernel_budget
        if kernel_budget is not None
        else (parsed_budget if parsed_budget is not None else DEFAULT_KERNEL_LINE_BUDGET)
    )
    budget_source = (
        "cli"
        if kernel_budget is not None
        else (
            "scripts/tests/test_kernel_design_guardrails.py"
            if parsed_budget is not None
            else "default"
        )
    )

    kernel_src = root / "kernel/src"
    kernel_files: List[Dict[str, Any]] = []
    kernel_total_lines = 0
    kernel_non_blank = 0

    if kernel_src.is_dir():
        for rs_file in sorted(kernel_src.rglob("*.rs")):
            lines, non_blank = _count_lines(rs_file)
            kernel_total_lines += lines
            kernel_non_blank += non_blank
            kernel_files.append(
                {
                    "path": rs_file.relative_to(root).as_posix(),
                    "lines": lines,
                    "non_blank_lines": non_blank,
                }
            )
        kernel_files.sort(key=lambda item: (-item["non_blank_lines"], item["path"]))

    headroom = budget - kernel_non_blank
    utilization_pct = round((kernel_non_blank / budget) * 100.0, 2) if budget > 0 else 0.0

    if not kernel_src.is_dir():
        kernel_status = "fail"
        kernel_summary = "kernel/src directory missing"
    elif kernel_non_blank > budget:
        kernel_status = "fail"
        kernel_summary = (
            f"Over budget: {kernel_non_blank:,} / {budget:,} non-blank lines "
            f"({abs(headroom):,} over, {utilization_pct:.2f}%)"
        )
    elif utilization_pct >= warn_utilization_pct:
        kernel_status = "warn"
        kernel_summary = (
            f"Within budget with tight headroom: {kernel_non_blank:,} / {budget:,} lines "
            f"({headroom:,} remaining, {utilization_pct:.2f}%)"
        )
    else:
        kernel_status = "green"
        kernel_summary = (
            f"Within budget: {kernel_non_blank:,} / {budget:,} lines "
            f"({headroom:,} remaining, {utilization_pct:.2f}%)"
        )

    inventory_rows: List[Dict[str, Any]] = []
    totals = {
        "no_std_modules": 0,
        "zero_copy_modules": 0,
        "simd_modules": 0,
        "cache_modules": 0,
        "total_rs_modules": 0,
    }

    for name in servers:
        src_dir = root / "servers" / name / "src"
        no_std_mods: List[str] = []
        zero_copy_mods: List[str] = []
        simd_mods: List[str] = []
        cache_mods: List[str] = []
        rs_count = 0

        if src_dir.is_dir():
            for rs_file in sorted(src_dir.rglob("*.rs")):
                rs_count += 1
                text = rs_file.read_text(encoding="utf-8", errors="replace")
                lower_text = text.lower()
                rel = rs_file.relative_to(root / "servers" / name).as_posix()
                stem_lower = rs_file.stem.lower()

                if "#![no_std]" in text:
                    no_std_mods.append(rel)
                if any(marker in lower_text for marker in ZERO_COPY_MARKERS):
                    zero_copy_mods.append(rel)
                if any(marker in text for marker in SIMD_MARKERS):
                    simd_mods.append(rel)
                if any(tok in stem_lower for tok in CACHE_FILENAME_TOKENS):
                    cache_mods.append(rel)

        totals["no_std_modules"] += len(no_std_mods)
        totals["zero_copy_modules"] += len(zero_copy_mods)
        totals["simd_modules"] += len(simd_mods)
        totals["cache_modules"] += len(cache_mods)
        totals["total_rs_modules"] += rs_count

        inventory_rows.append(
            {
                "server": name,
                "rs_modules": rs_count,
                "no_std_count": len(no_std_mods),
                "zero_copy_count": len(zero_copy_mods),
                "simd_count": len(simd_mods),
                "cache_count": len(cache_mods),
                "no_std_modules": no_std_mods,
                "zero_copy_modules": zero_copy_mods,
                "simd_modules": simd_mods,
                "cache_modules": cache_mods,
            }
        )

    return {
        "status": kernel_status,
        "summary": (
            f"{kernel_summary}; core servers adopt {totals['no_std_modules']} #![no_std], "
            f"{totals['zero_copy_modules']} zero-heap/zero-copy, "
            f"{totals['simd_modules']} SIMD/SWAR, and {totals['cache_modules']} cache/pool modules"
        ),
        "kernel": {
            "budget": budget,
            "budget_source": budget_source,
            "file_count": len(kernel_files),
            "total_lines": kernel_total_lines,
            "non_blank_lines": kernel_non_blank,
            "headroom": headroom,
            "utilization_pct": utilization_pct,
            "status": kernel_status,
            "top_files": kernel_files[:10],
        },
        "zero_copy_inventory": {
            "servers": inventory_rows,
            "totals": totals,
        },
    }


def _resolve_include_size(source_file: Path, rel_asset: str) -> Optional[int]:
    try:
        candidate = (source_file.parent / rel_asset).resolve()
        if candidate.is_file():
            return candidate.stat().st_size
    except OSError:
        pass
    return None


def _classify_sex_font_dependency(cargo_text: str) -> Optional[str]:
    """Classify an app's Cargo.toml dependency on `sex-font`.

    Returns:
      - "shared_pool" when `sex-font` sets `default-features = false` (or
        `default_features = false`) and does NOT enable `bundled-fonts` /
        `bundled_fonts`.
      - "static" when `sex-font` is declared with default features enabled or
        explicitly enables `bundled-fonts` / `bundled_fonts`.
      - None when `sex-font` is not a dependency.
    """
    try:
        manifest = tomllib.loads(cargo_text)
    except tomllib.TOMLDecodeError:
        match = re.search(r"^\s*sex-font\s*=(.*)$", cargo_text, re.MULTILINE)
        if not match:
            return None
        rhs = match.group(1)
        has_default_false = bool(
            re.search(r"\bdefault[-_]features\s*=\s*false\b", rhs, re.IGNORECASE)
        )
        enables_bundled = bool(re.search(r'"bundled[-_]fonts"', rhs, re.IGNORECASE))
        if has_default_false and not enables_bundled:
            return "shared_pool"
        return "static"

    dep_tables: List[Mapping[str, Any]] = []
    deps = manifest.get("dependencies")
    if isinstance(deps, Mapping):
        dep_tables.append(deps)
    targets = manifest.get("target")
    if isinstance(targets, Mapping):
        for target_cfg in targets.values():
            if isinstance(target_cfg, Mapping):
                target_deps = target_cfg.get("dependencies")
                if isinstance(target_deps, Mapping):
                    dep_tables.append(target_deps)

    saw_shared_pool = False
    for table in dep_tables:
        if "sex-font" not in table:
            continue
        spec = table["sex-font"]
        if isinstance(spec, Mapping):
            default_features = spec.get(
                "default-features", spec.get("default_features", True)
            )
            features = spec.get("features", [])
            enables_bundled = isinstance(features, list) and any(
                str(f).lower() in ("bundled-fonts", "bundled_fonts") for f in features
            )
            if default_features is False and not enables_bundled:
                saw_shared_pool = True
            else:
                return "static"
        else:
            return "static"

    return "shared_pool" if saw_shared_pool else None


def audit_static_font_assets(root: Path) -> Dict[str, Any]:
    """Scan apps/*/Cargo.toml and apps/*/src/ for embedded font/asset bloat."""
    apps_dir = root / "apps"
    direct_font_embeds: List[Dict[str, Any]] = []
    other_asset_embeds: List[Dict[str, Any]] = []
    bundled_font_cargo_flags: List[Dict[str, Any]] = []
    sex_font_consumers: List[str] = []
    shared_font_pool_clients: List[str] = []
    apps_scanned = 0

    if apps_dir.is_dir():
        for app_dir in sorted(p for p in apps_dir.iterdir() if p.is_dir()):
            app_name = app_dir.name
            cargo_toml = app_dir / "Cargo.toml"
            src_dir = app_dir / "src"
            if not cargo_toml.is_file() and not src_dir.is_dir():
                continue
            apps_scanned += 1

            if cargo_toml.is_file():
                cargo_text = cargo_toml.read_text(encoding="utf-8", errors="replace")
                sex_font_mode = _classify_sex_font_dependency(cargo_text)
                if sex_font_mode == "shared_pool":
                    shared_font_pool_clients.append(app_name)
                elif sex_font_mode == "static":
                    sex_font_consumers.append(app_name)
                found_flags = sorted(
                    {m.group(1) for m in BUNDLED_FONT_FEATURE_RE.finditer(cargo_text)}
                )
                if found_flags:
                    bundled_font_cargo_flags.append(
                        {
                            "app": app_name,
                            "manifest": cargo_toml.relative_to(root).as_posix(),
                            "features": found_flags,
                        }
                    )

            if src_dir.is_dir():
                for rs_file in sorted(src_dir.rglob("*.rs")):
                    text = rs_file.read_text(encoding="utf-8", errors="replace")
                    for match in INCLUDE_BYTES_RE.finditer(text):
                        asset_rel = match.group(1)
                        size_bytes = _resolve_include_size(rs_file, asset_rel)
                        entry = {
                            "app": app_name,
                            "source": rs_file.relative_to(root).as_posix(),
                            "asset": asset_rel,
                            "bytes": size_bytes,
                        }
                        if asset_rel.lower().endswith(FONT_EXTENSIONS):
                            direct_font_embeds.append(entry)
                        else:
                            other_asset_embeds.append(entry)

    # Also measure static font footprint embedded inside crates/sex-font/src/
    sex_font_src = root / "crates/sex-font/src"
    sex_font_embeds: List[Dict[str, Any]] = []
    if sex_font_src.is_dir():
        for rs_file in sorted(sex_font_src.rglob("*.rs")):
            text = rs_file.read_text(encoding="utf-8", errors="replace")
            for match in INCLUDE_BYTES_RE.finditer(text):
                asset_rel = match.group(1)
                if asset_rel.lower().endswith(SEX_FONT_ASSET_EXTENSIONS):
                    sex_font_embeds.append(
                        {
                            "source": rs_file.relative_to(root).as_posix(),
                            "asset": asset_rel,
                            "bytes": _resolve_include_size(rs_file, asset_rel),
                        }
                    )

    direct_font_bytes = sum(e["bytes"] or 0 for e in direct_font_embeds)
    other_asset_bytes = sum(e["bytes"] or 0 for e in other_asset_embeds)
    sex_font_static_bytes = sum(e["bytes"] or 0 for e in sex_font_embeds)

    # If N apps statically link sex-font's embedded assets, migrating to a single
    # SharedFontPool eliminates (N - 1) duplicate copies of the embedded font blob
    # plus all direct app-level font include_bytes! copies.
    duplicated_sex_font_bytes = (
        sex_font_static_bytes * max(0, len(sex_font_consumers) - 1)
        if sex_font_consumers
        else 0
    )
    estimated_pool_savings_bytes = direct_font_bytes + duplicated_sex_font_bytes
    estimated_pool_saved_bytes = sex_font_static_bytes * len(shared_font_pool_clients)

    direct_apps = sorted({e["app"] for e in direct_font_embeds})
    flagged_apps = sorted({e["app"] for e in bundled_font_cargo_flags})
    migration_candidates = sorted(
        set(direct_apps) | set(flagged_apps) | set(sex_font_consumers)
    )

    if direct_font_embeds or bundled_font_cargo_flags or (
        len(sex_font_consumers) > 1 and sex_font_static_bytes > 0
    ):
        status = "warn"
        migrated_note = (
            f" ({len(shared_font_pool_clients)} app(s) already on SharedFontPool)"
            if shared_font_pool_clients
            else ""
        )
        summary = (
            f"{len(direct_font_embeds)} direct app font include_bytes! "
            f"({direct_font_bytes:,} B across {len(direct_apps)} app(s)), "
            f"{len(bundled_font_cargo_flags)} app(s) with bundled-font Cargo features, "
            f"{len(sex_font_consumers)} app(s) linking static sex-font "
            f"({sex_font_static_bytes:,} B per binary){migrated_note} -> "
            f"~{estimated_pool_savings_bytes / (1024 * 1024):.1f} MiB SharedFontPool savings opportunity"
        )
    else:
        status = "green"
        if shared_font_pool_clients:
            saved_mib = estimated_pool_saved_bytes / (1024 * 1024)
            summary = (
                f"0 direct app font embeds, 0 bundled-font Cargo flags across {apps_scanned} apps; "
                f"{len(shared_font_pool_clients)} app(s) migrated to SharedFontPool "
                f"(default-features = false, ~{saved_mib:.1f} MiB saved)"
            )
        else:
            summary = (
                f"0 direct app font embeds, 0 bundled-font Cargo flags across {apps_scanned} apps"
            )

    return {
        "status": status,
        "summary": summary,
        "apps_scanned": apps_scanned,
        "direct_font_embeds": direct_font_embeds,
        "direct_font_bytes": direct_font_bytes,
        "bundled_font_cargo_flags": bundled_font_cargo_flags,
        "sex_font_consumers": sorted(sex_font_consumers),
        "shared_font_pool_clients": sorted(shared_font_pool_clients),
        "sex_font_static_embeds": sex_font_embeds,
        "sex_font_static_bytes": sex_font_static_bytes,
        "estimated_shared_font_pool_savings_bytes": estimated_pool_savings_bytes,
        "estimated_shared_font_pool_saved_bytes": estimated_pool_saved_bytes,
        "migration_candidate_apps": migration_candidates,
        "other_asset_embeds_count": len(other_asset_embeds),
        "other_asset_embeds_bytes": other_asset_bytes,
        "other_asset_embeds": other_asset_embeds,
    }


def run_audit(
    root: Path,
    servers: Sequence[str] = CORE_SERVERS,
    monolith_threshold: int = DEFAULT_MONOLITH_THRESHOLD,
    watch_threshold: int = DEFAULT_WATCH_THRESHOLD,
    kernel_budget: Optional[int] = None,
    warn_utilization_pct: float = DEFAULT_KERNEL_WARN_PCT,
) -> Dict[str, Any]:
    """Run all three efficiency audits and return a unified report dictionary."""
    root = root.resolve()
    monoliths = audit_server_monoliths(
        root=root,
        servers=servers,
        monolith_threshold=monolith_threshold,
        watch_threshold=watch_threshold,
    )
    kernel_zc = audit_kernel_and_zero_copy(
        root=root,
        servers=servers,
        kernel_budget=kernel_budget,
        warn_utilization_pct=warn_utilization_pct,
    )
    fonts = audit_static_font_assets(root=root)

    overall_status = rollup_status(
        [monoliths["status"], kernel_zc["status"], fonts["status"]]
    )

    return {
        "schema_version": 1,
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "git": _git_metadata(root),
        "overall_status": overall_status,
        "sections": {
            "server_monoliths": monoliths,
            "kernel_and_zero_copy": kernel_zc,
            "static_font_assets": fonts,
        },
    }


def _fmt_bytes(num_bytes: Optional[int]) -> str:
    if num_bytes is None:
        return "unresolved"
    if num_bytes >= 1024 * 1024:
        return f"{num_bytes / (1024 * 1024):.2f} MiB ({num_bytes:,} B)"
    if num_bytes >= 1024:
        return f"{num_bytes / 1024:.1f} KiB ({num_bytes:,} B)"
    return f"{num_bytes:,} B"


def render_markdown(report: Mapping[str, Any]) -> str:
    """Render an executive Markdown efficiency report from an audit report dict."""
    git = report.get("git", {})
    head = git.get("head") or "unknown"
    branch = git.get("branch") or "unknown"
    generated_at = report.get("generated_at", "unknown")
    overall_badge = STATUS_BADGE.get(report.get("overall_status", "warn"), "WARN")

    sections = report["sections"]
    monoliths = sections["server_monoliths"]
    kernel_zc = sections["kernel_and_zero_copy"]
    fonts = sections["static_font_assets"]

    lines: List[str] = [
        "# SexOS Resource & Architecture Efficiency Report",
        "",
        "> **Machine-generated by `scripts/resource_efficiency_audit.py`.**",
        "> Audits live server decomposition, kernel line budget & zero-copy adoption, and duplicated static font/asset bloat across `apps/`.",
        "",
        f"- **Overall Status:** **{overall_badge}**",
        f"- **Git / Generated:** `{branch}` @ `{head}` (`{generated_at}`)",
        "",
        "## Executive Summary",
        "",
        "| Audit Pillar | Status | Headline Finding |",
        "| :--- | :---: | :--- |",
        f"| 1. Server Monolith Decomposition | **{STATUS_BADGE[monoliths['status']]}** | {monoliths['summary']} |",
        f"| 2. Kernel Budget & Zero-Copy Adoption | **{STATUS_BADGE[kernel_zc['status']]}** | {kernel_zc['summary']} |",
        f"| 3. Duplicated Static Font & Asset Audit | **{STATUS_BADGE[fonts['status']]}** | {fonts['summary']} |",
        "",
        "## 1. Server Monolith Decomposition Tracker",
        "",
        f"Thresholds: monolith alert `> {monoliths['monolith_threshold']:,}` lines, decomposition watchlist `> {monoliths['watch_threshold']:,}` lines.",
        "",
        "| Server | `main.rs` Lines | `.rs` Modules | Total Lines | Largest File (Lines) | Status |",
        "| :--- | ---: | ---: | ---: | :--- | :---: |",
    ]

    for row in monoliths["servers"]:
        if not row["present"]:
            lines.append(
                f"| `{row['server']}` | — | 0 | 0 | *missing* | **{STATUS_BADGE[row['status']]}** |"
            )
            continue
        largest_str = (
            f"`{row['largest_file']}` ({row['largest_file_lines']:,})"
            if row["largest_file"]
            else "—"
        )
        lines.append(
            f"| `{row['server']}` | {row['main_rs_lines']:,} | {row['module_count']} | "
            f"{row['total_lines']:,} | {largest_str} | **{STATUS_BADGE[row['status']]}** |"
        )

    totals_m = monoliths["totals"]
    lines.append(
        f"| **Total ({totals_m['servers_present']}/{totals_m['servers_audited']} present)** | "
        f"— | **{totals_m['module_count']}** | **{totals_m['total_lines']:,}** | "
        f"**{totals_m['monolith_count']} monolith / {totals_m['watchlist_count']} watch** | "
        f"**{STATUS_BADGE[monoliths['status']]}** |"
    )
    lines.append("")

    if monoliths["monolith_files"]:
        lines.append("### Monoliths Requiring Immediate Split (> 10,000 lines)")
        lines.append("")
        for item in monoliths["monolith_files"]:
            lines.append(
                f"- `{item['path']}` (`{item['server']}`): **{item['lines']:,}** lines "
                f"({item['non_blank_lines']:,} non-blank)"
            )
        lines.append("")

    if monoliths["watchlist_files"]:
        lines.append(
            f"### Decomposition Watchlist (> {monoliths['watch_threshold']:,} lines)"
        )
        lines.append("")
        for item in monoliths["watchlist_files"]:
            lines.append(
                f"- `{item['path']}` (`{item['server']}`): **{item['lines']:,}** lines "
                f"({item['non_blank_lines']:,} non-blank)"
            )
        lines.append("")

    # Section 2: Kernel Budget & Zero-Copy Adoption
    k = kernel_zc["kernel"]
    zc = kernel_zc["zero_copy_inventory"]
    zc_totals = zc["totals"]
    lines.extend(
        [
            "## 2. Kernel Budget & Zero-Copy Adoption Inventory",
            "",
            f"- **Kernel Line Budget (`kernel/src/`):** **{k['non_blank_lines']:,}** / `{k['budget']:,}` non-blank Rust lines "
            f"(`{k['utilization_pct']:.2f}%`, **{k['headroom']:,}** lines headroom across `{k['file_count']}` files; budget source: `{k['budget_source']}`)",
            f"- **Core Server Efficiency Modules:** `{zc_totals['no_std_modules']}` `#![no_std]`, "
            f"`{zc_totals['zero_copy_modules']}` zero-heap/zero-copy, "
            f"`{zc_totals['simd_modules']}` SIMD/SWAR, "
            f"`{zc_totals['cache_modules']}` bounded cache/pool/ring modules "
            f"(across `{zc_totals['total_rs_modules']}` `.rs` files)",
            "",
            "| Server | `.rs` Modules | `#![no_std]` | Zero-Heap / Zero-Copy | SIMD / SWAR | Cache / Pool / Ring |",
            "| :--- | ---: | ---: | ---: | ---: | ---: |",
        ]
    )

    for row in zc["servers"]:
        lines.append(
            f"| `{row['server']}` | {row['rs_modules']} | {row['no_std_count']} | "
            f"{row['zero_copy_count']} | {row['simd_count']} | {row['cache_count']} |"
        )
    lines.append(
        f"| **Total** | **{zc_totals['total_rs_modules']}** | **{zc_totals['no_std_modules']}** | "
        f"**{zc_totals['zero_copy_modules']}** | **{zc_totals['simd_modules']}** | "
        f"**{zc_totals['cache_modules']}** |"
    )
    lines.append("")

    # Section 3: Static Font / Asset Audit
    lines.extend(
        [
            "## 3. Duplicated Static Font & Asset Audit (`SharedFontPool` Migration Guide)",
            "",
            f"- **Apps Scanned:** `{fonts['apps_scanned']}`",
            f"- **Direct App `.ttf`/`.otf` `include_bytes!` Embeds:** `{len(fonts['direct_font_embeds'])}` ({_fmt_bytes(fonts['direct_font_bytes'])})",
            f"- **Bundled-Font Cargo Feature Flags (`default_fonts` / `bundled-fonts`):** `{len(fonts['bundled_font_cargo_flags'])}` app(s)",
            f"- **Apps Linking Static `sex-font` Crate:** `{len(fonts['sex_font_consumers'])}` app(s) "
            f"(each statically embedding `{len(fonts['sex_font_static_embeds'])}` font/emoji blobs = {_fmt_bytes(fonts['sex_font_static_bytes'])})",
            f"- **Apps Migrated to `SharedFontPool` (`default-features = false`):** `{len(fonts.get('shared_font_pool_clients', []))}` app(s) "
            f"(~{fonts.get('estimated_shared_font_pool_saved_bytes', 0) / (1024 * 1024):.1f} MiB saved)",
            f"- **Estimated `SharedFontPool` Deduplication Opportunity:** **{_fmt_bytes(fonts['estimated_shared_font_pool_savings_bytes'])}**",
            f"- **Other App `include_bytes!` Assets (non-font):** `{fonts['other_asset_embeds_count']}` ({_fmt_bytes(fonts['other_asset_embeds_bytes'])})",
            "",
        ]
    )

    if fonts["direct_font_embeds"]:
        lines.extend(
            [
                "### Direct Font `include_bytes!` Hits in `apps/*/src/`",
                "",
                "| App | Source File | Embedded Asset | Size |",
                "| :--- | :--- | :--- | ---: |",
            ]
        )
        for item in fonts["direct_font_embeds"]:
            lines.append(
                f"| `{item['app']}` | `{item['source']}` | `{item['asset']}` | {_fmt_bytes(item['bytes'])} |"
            )
        lines.append("")

    if fonts["bundled_font_cargo_flags"]:
        lines.extend(
            [
                "### Bundled-Font Cargo Feature Flags in `apps/*/Cargo.toml`",
                "",
                "| App | Manifest | Feature Flags |",
                "| :--- | :--- | :--- |",
            ]
        )
        for item in fonts["bundled_font_cargo_flags"]:
            feats = ", ".join(f"`{f}`" for f in item["features"])
            lines.append(f"| `{item['app']}` | `{item['manifest']}` | {feats} |")
        lines.append("")

    if fonts["sex_font_consumers"]:
        consumer_list = ", ".join(f"`{a}`" for a in fonts["sex_font_consumers"])
        lines.extend(
            [
                "### Static `sex-font` Consumers (SharedFontPool Migration Targets)",
                "",
                f"{len(fonts['sex_font_consumers'])} apps currently depend on `crates/sex-font`, which statically embeds "
                f"{len(fonts['sex_font_static_embeds'])} font/emoji files ({_fmt_bytes(fonts['sex_font_static_bytes'])}) via `include_bytes!`: "
                f"{consumer_list}.",
                "",
            ]
        )

    if fonts.get("shared_font_pool_clients"):
        client_list = ", ".join(f"`{a}`" for a in fonts["shared_font_pool_clients"])
        lines.extend(
            [
                "### `SharedFontPool` Clients (`sex-font` with `default-features = false`)",
                "",
                f"{len(fonts['shared_font_pool_clients'])} app(s) use `sex-font` without `bundled-fonts` "
                f"(saving ~{fonts.get('estimated_shared_font_pool_saved_bytes', 0) / (1024 * 1024):.1f} MiB of static font embeds): "
                f"{client_list}.",
                "",
            ]
        )

    return "\n".join(lines).rstrip() + "\n"


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Audit SexOS server monoliths, kernel budget & zero-copy adoption, and duplicated static font assets."
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=DEFAULT_ROOT,
        help="Repository root directory (default: parent of scripts/).",
    )
    parser.add_argument(
        "--monolith-threshold",
        type=int,
        default=DEFAULT_MONOLITH_THRESHOLD,
        help=f"Line count threshold flagging a server monolith (default: {DEFAULT_MONOLITH_THRESHOLD}).",
    )
    parser.add_argument(
        "--watch-threshold",
        type=int,
        default=DEFAULT_WATCH_THRESHOLD,
        help=f"Line count threshold flagging a decomposition watchlist file (default: {DEFAULT_WATCH_THRESHOLD}).",
    )
    parser.add_argument(
        "--kernel-budget",
        type=int,
        default=None,
        help=f"Override kernel non-blank line budget (default: read from guardrails or {DEFAULT_KERNEL_LINE_BUDGET}).",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        default=None,
        help="Optional path to write JSON audit report.",
    )
    parser.add_argument(
        "--markdown-out",
        type=Path,
        default=None,
        help="Optional path to write executive Markdown report (e.g. docs/perf/EFFICIENCY_REPORT.md).",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="Exit non-zero if overall status is FAIL.",
    )
    return parser


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    report = run_audit(
        root=args.root,
        monolith_threshold=args.monolith_threshold,
        watch_threshold=args.watch_threshold,
        kernel_budget=args.kernel_budget,
    )

    if args.json_out is not None:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(
            json.dumps(report, indent=2, sort_keys=False) + "\n",
            encoding="utf-8",
        )

    if args.markdown_out is not None:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_out.write_text(
            render_markdown(report),
            encoding="utf-8",
        )

    s = report["sections"]
    print(
        f"SexOS Resource Efficiency Audit: OVERALL={STATUS_BADGE[report['overall_status']]} | "
        f"Monoliths={STATUS_BADGE[s['server_monoliths']['status']]} "
        f"({s['server_monoliths']['totals']['monolith_count']} > {args.monolith_threshold}, "
        f"{s['server_monoliths']['totals']['watchlist_count']} > {args.watch_threshold}) | "
        f"Kernel={STATUS_BADGE[s['kernel_and_zero_copy']['status']]} "
        f"({s['kernel_and_zero_copy']['kernel']['non_blank_lines']}/{s['kernel_and_zero_copy']['kernel']['budget']}) | "
        f"Fonts={STATUS_BADGE[s['static_font_assets']['status']]} "
        f"({len(s['static_font_assets']['direct_font_embeds'])} direct, "
        f"{len(s['static_font_assets']['sex_font_consumers'])} sex-font, "
        f"{len(s['static_font_assets']['shared_font_pool_clients'])} shared-pool)"
    )

    if args.strict and report["overall_status"] == "fail":
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
