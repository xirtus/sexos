# SPDX-License-Identifier: GPL-3.0-only
"""Mechanical license & Linux-driver bridge compliance guardrails for
docs/DESIGN_GUARDRAILS.md §3 and docs/BRIDGE_LEDGER.md.

Enforces across the SexOS tree:
1. `docs/BRIDGE_LEDGER.md` exists, contains all required sections (1–5), and
   every Markdown table parses cleanly with consistent column counts.
2. Zero `GPL-2.0-only` crate (or `tuxedo` bridge adapter) is ever depended on
   directly or transitively by `kernel/Cargo.toml` or any `GPL-3.0-only` app
   crate (`apps/*/Cargo.toml`), and any `GPL-2.0-only` component has a row in
   Table 1 of `docs/BRIDGE_LEDGER.md`.
3. Wave 1–4 crates (`servers/collar/Cargo.toml`, `crates/sex-collar/Cargo.toml`,
   `crates/sex-web/Cargo.toml`, `crates/weft/Cargo.toml`,
   `crates/spindle-shell/Cargo.toml`, `apps/splicy/Cargo.toml`, etc.) declare
   explicit valid SPDX licenses (`GPL-3.0-only` or `GPL-2.0-or-later OR MIT`).
"""
from collections import deque
from pathlib import Path
import re
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
DESIGN_GUARDRAILS = ROOT / "docs" / "DESIGN_GUARDRAILS.md"
BRIDGE_LEDGER = ROOT / "docs" / "BRIDGE_LEDGER.md"
ROOT_CARGO_TOML = ROOT / "Cargo.toml"
KERNEL_CARGO_TOML = ROOT / "kernel" / "Cargo.toml"

ALLOWED_SEXOS_LICENSES = frozenset({
    "GPL-3.0-only",
    "GPL-2.0-or-later OR MIT",
})

# Newly added / audited Wave 1-4 crates that must carry an explicit SPDX license
# string (not omitted and not an unapproved license) per DESIGN_GUARDRAILS.md §3.
WAVE1_TO_4_EXPLICIT_LICENSE_CRATES = (
    "servers/collar/Cargo.toml",
    "crates/sex-collar/Cargo.toml",
    "crates/sex-web/Cargo.toml",
    "crates/weft/Cargo.toml",
    "crates/spindle-shell/Cargo.toml",
    "crates/sex-net/Cargo.toml",
    "crates/sex-vt/Cargo.toml",
    "crates/sex-pdx/Cargo.toml",
    "crates/sex-hwdb/Cargo.toml",
    "apps/splicy/Cargo.toml",
    "apps/settings/Cargo.toml",
    "apps/monitor/Cargo.toml",
    "fuzz/Cargo.toml",
)

REQUIRED_LEDGER_SECTIONS = (
    "## 1. Bridges",
    "## 2. Native drivers",
    "## 3. Device firmware",
    "## 4. Third-party code",
    "## 5. Foreign code",
)


def parse_markdown_tables(markdown: str) -> list[list[list[str]]]:
    """Parse GitHub-Flavored Markdown pipe tables into a list of tables, where
    each table is a list of rows and each row is a list of stripped cell strings.
    Raises ValueError if a table separator or column count is malformed."""
    tables: list[list[list[str]]] = []
    lines = markdown.splitlines()
    i = 0
    n = len(lines)
    while i < n:
        line = lines[i].strip()
        if line.startswith("|") and line.endswith("|") and line.count("|") >= 2:
            raw_rows: list[str] = []
            while i < n and lines[i].strip().startswith("|") and lines[i].strip().endswith("|"):
                raw_rows.append(lines[i].strip())
                i += 1
            if len(raw_rows) < 2:
                raise ValueError(f"Malformed Markdown table near line {i}: fewer than 2 rows")

            def split_cells(row: str) -> list[str]:
                return [c.strip() for c in row.strip("|").split("|")]

            header = split_cells(raw_rows[0])
            sep = split_cells(raw_rows[1])
            if len(sep) != len(header):
                raise ValueError(
                    f"Malformed table separator near line {i}: "
                    f"expected {len(header)} cols, got {len(sep)}"
                )
            for cell in sep:
                if not re.fullmatch(r":?-{2,}:?", cell):
                    raise ValueError(f"Invalid table separator cell {cell!r} near line {i}")

            parsed_rows = [header]
            for row_idx, raw in enumerate(raw_rows[2:], start=2):
                cells = split_cells(raw)
                if len(cells) != len(header):
                    raise ValueError(
                        f"Table row {row_idx} near line {i} has {len(cells)} cols, "
                        f"expected {len(header)}"
                    )
                parsed_rows.append(cells)
            tables.append(parsed_rows)
            continue
        i += 1
    return tables


def collect_all_dep_names(manifest: dict) -> set[str]:
    """Return every Cargo dependency package name declared in a manifest."""
    deps: set[str] = set()

    def harvest(table: dict) -> None:
        for section in ("dependencies", "build-dependencies", "dev-dependencies"):
            sec = table.get(section, {})
            if not isinstance(sec, dict):
                continue
            for key, spec in sec.items():
                if isinstance(spec, dict) and isinstance(spec.get("package"), str):
                    deps.add(spec["package"])
                else:
                    deps.add(key)

    harvest(manifest)
    for target_cfg in manifest.get("target", {}).values():
        if isinstance(target_cfg, dict):
            harvest(target_cfg)
    return deps


def resolve_effective_license(manifest: dict, workspace_license: str) -> str | None:
    """Resolve `package.license`, handling `license = { workspace = true }`."""
    pkg = manifest.get("package", {})
    lic = pkg.get("license")
    if isinstance(lic, str):
        return lic.strip()
    if isinstance(lic, dict) and lic.get("workspace") is True:
        return workspace_license
    return None


def component_has_gpl2_only_spdx(component_dir: Path) -> bool:
    """Check whether any Rust/C source file under `component_dir` carries a
    `SPDX-License-Identifier: GPL-2.0-only` header."""
    for p in component_dir.rglob("*"):
        if p.is_file() and p.suffix in (".rs", ".c", ".h"):
            try:
                head = p.read_text(encoding="utf-8", errors="replace")[:400]
            except OSError:
                continue
            if "SPDX-License-Identifier: GPL-2.0-only" in head:
                return True
    return False


def scan_workspace_crates() -> tuple[str, dict[str, dict]]:
    """Scan `kernel/`, `crates/`, `servers/`, `apps/` and return
    `(workspace_license, {package_name: metadata})`."""
    ws_manifest = tomllib.loads(ROOT_CARGO_TOML.read_text(encoding="utf-8"))
    ws_license = ws_manifest.get("workspace", {}).get("package", {}).get("license", "")
    crates: dict[str, dict] = {}

    manifest_paths: list[Path] = []
    if KERNEL_CARGO_TOML.exists():
        manifest_paths.append(KERNEL_CARGO_TOML)
    for top in ("crates", "servers", "apps"):
        manifest_paths.extend(sorted((ROOT / top).glob("*/Cargo.toml")))

    for path in manifest_paths:
        manifest = tomllib.loads(path.read_text(encoding="utf-8"))
        pkg = manifest.get("package", {})
        name = pkg.get("name")
        if not name:
            continue
        rel_dir = str(path.parent.relative_to(ROOT))
        eff_lic = resolve_effective_license(manifest, ws_license)
        is_gpl2_only = (
            (eff_lic is not None and "GPL-2.0-only" in eff_lic)
            or component_has_gpl2_only_spdx(path.parent)
        )
        crates[name] = {
            "name": name,
            "rel_dir": rel_dir,
            "top": path.parent.relative_to(ROOT).parts[0],
            "manifest_path": path,
            "license": eff_lic,
            "deps": collect_all_dep_names(manifest),
            "gpl2_only": is_gpl2_only,
        }
    return ws_license, crates


def transitive_local_deps(start_pkg: str, crates: dict[str, dict]) -> set[str]:
    """Compute all local workspace crates reachable from `start_pkg` via Cargo deps."""
    visited: set[str] = set()
    queue: deque[str] = deque(crates[start_pkg]["deps"])
    while queue:
        dep = queue.popleft()
        if dep in visited:
            continue
        visited.add(dep)
        if dep in crates:
            queue.extend(crates[dep]["deps"])
    return visited


class LicenseAndBridgeGuardrails(unittest.TestCase):
    def test_bridge_ledger_exists_and_parses_cleanly(self):
        """docs/BRIDGE_LEDGER.md must exist, contain §1–§5, and have well-formed tables."""
        self.assertTrue(BRIDGE_LEDGER.exists(), "missing docs/BRIDGE_LEDGER.md")
        self.assertTrue(DESIGN_GUARDRAILS.exists(), "missing docs/DESIGN_GUARDRAILS.md")

        guardrails_text = DESIGN_GUARDRAILS.read_text(encoding="utf-8")
        self.assertIn(
            "## 3. Linux drivers are temporary bridges; native drivers are the goal",
            guardrails_text,
            "DESIGN_GUARDRAILS.md missing §3 bridge & license contract",
        )
        self.assertIn("docs/BRIDGE_LEDGER.md", guardrails_text)

        ledger_text = BRIDGE_LEDGER.read_text(encoding="utf-8")
        for heading in REQUIRED_LEDGER_SECTIONS:
            self.assertIn(
                heading,
                ledger_text,
                f"docs/BRIDGE_LEDGER.md missing required section {heading!r}",
            )

        tables = parse_markdown_tables(ledger_text)
        self.assertGreaterEqual(
            len(tables),
            len(REQUIRED_LEDGER_SECTIONS),
            f"expected at least {len(REQUIRED_LEDGER_SECTIONS)} Markdown tables in "
            f"docs/BRIDGE_LEDGER.md, found {len(tables)}",
        )
        # Table 1 (Bridges) must have the canonical 6-column schema.
        self.assertEqual(len(tables[0][0]), 6, "Table 1 (Bridges) must have 6 columns")
        self.assertEqual(tables[0][0][0], "Component")
        self.assertEqual(tables[0][0][-1], "Status")

    def test_no_gpl2_only_crate_depended_on_by_kernel_or_gpl3_apps(self):
        """Neither kernel/Cargo.toml nor any GPL-3.0-only app may depend (directly or
        transitively) on any GPL-2.0-only crate or the tuxedo bridge adapter."""
        ws_license, crates = scan_workspace_crates()
        self.assertEqual(ws_license, "GPL-3.0-only")

        gpl2_only_pkgs = {
            name for name, info in crates.items() if info["gpl2_only"]
        }
        forbidden_pkgs = gpl2_only_pkgs | {"tuxedo"}

        # 1. Kernel must never depend on GPL-2.0-only or tuxedo.
        kernel_pkg = next(
            (name for name, info in crates.items() if info["rel_dir"] == "kernel"),
            None,
        )
        self.assertIsNotNone(kernel_pkg, "kernel/Cargo.toml package not found")
        kernel_reach = transitive_local_deps(kernel_pkg, crates)
        bad_kernel = sorted(kernel_reach & forbidden_pkgs)
        self.assertEqual(
            bad_kernel,
            [],
            f"DESIGN_GUARDRAILS §3 violation: kernel depends on GPL-2.0-only/bridge crate(s): {bad_kernel}",
        )

        # 2. No GPL-3.0-only app crate may depend (directly or transitively) on GPL-2.0-only or tuxedo.
        app_violations: list[str] = []
        gpl3_apps_checked = 0
        for name, info in sorted(crates.items()):
            if info["top"] != "apps":
                continue
            if info["license"] != "GPL-3.0-only":
                continue
            gpl3_apps_checked += 1
            reach = transitive_local_deps(name, crates)
            bad = sorted(reach & forbidden_pkgs)
            if bad:
                app_violations.append(f"{info['rel_dir']} ({name}) -> {bad}")

        self.assertGreater(gpl3_apps_checked, 0, "expected at least one GPL-3.0-only app crate")
        self.assertEqual(
            app_violations,
            [],
            "DESIGN_GUARDRAILS §3 violation: GPL-3.0-only app(s) depend on GPL-2.0-only/bridge crate(s):\n"
            + "\n".join(app_violations),
        )

        # 3. Every GPL-2.0-only or tuxedo-depending component (except servers/tuxedo) must be in Table 1.
        ledger_text = BRIDGE_LEDGER.read_text(encoding="utf-8")
        table1_section = ledger_text.split("## 1.", 1)[1].split("## 2.", 1)[0]
        unlisted_bridges: list[str] = []
        for info in sorted(crates.values(), key=lambda x: x["rel_dir"]):
            if info["rel_dir"] == "servers/tuxedo":
                continue
            if info["gpl2_only"] or ("tuxedo" in info["deps"]):
                if info["rel_dir"] not in table1_section:
                    unlisted_bridges.append(info["rel_dir"])
        self.assertEqual(
            unlisted_bridges,
            [],
            f"GPL-2.0-only / tuxedo bridge component(s) missing from BRIDGE_LEDGER Table 1: {unlisted_bridges}",
        )

    def test_wave1_to_wave4_crates_declare_explicit_valid_spdx_licenses(self):
        """Wave 1-4 crates must declare explicit valid SPDX licenses
        (`GPL-3.0-only` or `GPL-2.0-or-later OR MIT`)."""
        violations: list[str] = []
        for rel_path in WAVE1_TO_4_EXPLICIT_LICENSE_CRATES:
            path = ROOT / rel_path
            if not path.exists():
                violations.append(f"{rel_path}: manifest does not exist")
                continue
            try:
                manifest = tomllib.loads(path.read_text(encoding="utf-8"))
            except tomllib.TOMLDecodeError as exc:
                violations.append(f"{rel_path}: invalid TOML: {exc}")
                continue
            lic = manifest.get("package", {}).get("license")
            if not isinstance(lic, str) or lic.strip() not in ALLOWED_SEXOS_LICENSES:
                violations.append(
                    f"{rel_path}: license={lic!r}, expected one of {sorted(ALLOWED_SEXOS_LICENSES)}"
                )
        self.assertEqual(
            violations,
            [],
            "Wave 1-4 crate license guardrail failures:\n" + "\n".join(violations),
        )


if __name__ == "__main__":
    unittest.main()
