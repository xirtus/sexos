#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for scripts/resource_efficiency_audit.py."""
from __future__ import annotations

import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = SCRIPTS_DIR.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import resource_efficiency_audit as audit  # noqa: E402


def _write(path: Path, content: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def _write_bytes(path: Path, data: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def _make_lines(count: int, text: str = "fn tick() {}") -> str:
    return "\n".join(text for _ in range(count)) + "\n"


def _seed_minimal_servers(root: Path, servers: tuple[str, ...] = audit.CORE_SERVERS) -> None:
    for srv in servers:
        _write(root / "servers" / srv / "src" / "main.rs", "#![no_std]\nfn main() {}\n")


class TestRollupStatus(unittest.TestCase):
    def test_rollup_precedence(self) -> None:
        self.assertEqual(audit.rollup_status(["green", "green"]), "green")
        self.assertEqual(audit.rollup_status(["green", "warn"]), "warn")
        self.assertEqual(audit.rollup_status(["warn", "fail", "green"]), "fail")
        self.assertEqual(audit.rollup_status([]), "warn")


class TestServerMonolithAudit(unittest.TestCase):
    def test_all_healthy_servers_green(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _seed_minimal_servers(root)
            res = audit.audit_server_monoliths(root)
            self.assertEqual(res["status"], "green")
            self.assertEqual(res["totals"]["servers_audited"], len(audit.CORE_SERVERS))
            self.assertEqual(res["totals"]["servers_present"], len(audit.CORE_SERVERS))
            self.assertEqual(res["totals"]["monolith_count"], 0)
            self.assertEqual(res["totals"]["watchlist_count"], 0)

    def test_flags_watchlist_and_monolith_in_main_and_submodule(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _seed_minimal_servers(root)
            # Watchlist (> 5000, <= 10000) in sexnet/src/main.rs
            _write(root / "servers/sexnet/src/main.rs", _make_lines(6_000))
            # Monolith (> 10000) in sexfiles/src/backends/diskfs.rs while main.rs stays tiny
            _write(root / "servers/sexfiles/src/main.rs", _make_lines(50))
            _write(root / "servers/sexfiles/src/backends/diskfs.rs", _make_lines(10_500))

            res = audit.audit_server_monoliths(root)
            self.assertEqual(res["status"], "fail")
            self.assertEqual(res["totals"]["monolith_count"], 1)
            self.assertEqual(res["totals"]["watchlist_count"], 1)
            self.assertEqual(
                res["monolith_files"][0]["path"],
                "servers/sexfiles/src/backends/diskfs.rs",
            )
            self.assertEqual(
                res["watchlist_files"][0]["path"],
                "servers/sexnet/src/main.rs",
            )
            by_server = {row["server"]: row for row in res["servers"]}
            self.assertEqual(by_server["sexfiles"]["status"], "fail")
            self.assertEqual(by_server["sexfiles"]["main_rs_lines"], 50)
            self.assertEqual(by_server["sexfiles"]["largest_file"], "src/backends/diskfs.rs")
            self.assertEqual(by_server["sexfiles"]["largest_file_lines"], 10_500)
            self.assertEqual(by_server["sexnet"]["status"], "warn")
            self.assertEqual(by_server["collar"]["status"], "green")

    def test_missing_server_warns(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _seed_minimal_servers(root, ("silk-shell", "sexdisplay"))
            res = audit.audit_server_monoliths(root, servers=("silk-shell", "sexdisplay", "collar"))
            self.assertEqual(res["status"], "warn")
            self.assertEqual(res["missing_servers"], ["collar"])
            self.assertEqual(res["totals"]["servers_present"], 2)


class TestKernelAndZeroCopyAudit(unittest.TestCase):
    def test_kernel_budget_thresholds_and_guardrail_parsing(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _seed_minimal_servers(root)
            _write(
                root / "scripts/tests/test_kernel_design_guardrails.py",
                "KERNEL_LINE_BUDGET = 1_000\n",
            )
            # 800 non-blank lines -> 80% -> green
            _write(root / "kernel/src/lib.rs", _make_lines(800) + "\n\n\n")
            res_green = audit.audit_kernel_and_zero_copy(root)
            self.assertEqual(res_green["kernel"]["budget"], 1_000)
            self.assertEqual(res_green["kernel"]["non_blank_lines"], 800)
            self.assertEqual(res_green["kernel"]["headroom"], 200)
            self.assertEqual(res_green["status"], "green")

            # 960 non-blank lines -> 96% -> warn
            _write(root / "kernel/src/lib.rs", _make_lines(960))
            res_warn = audit.audit_kernel_and_zero_copy(root)
            self.assertEqual(res_warn["status"], "warn")

            # 1050 non-blank lines -> 105% -> fail
            _write(root / "kernel/src/lib.rs", _make_lines(1_050))
            res_fail = audit.audit_kernel_and_zero_copy(root)
            self.assertEqual(res_fail["status"], "fail")
            self.assertEqual(res_fail["kernel"]["headroom"], -50)

            # CLI override raises budget to 2000 -> green
            res_override = audit.audit_kernel_and_zero_copy(root, kernel_budget=2_000)
            self.assertEqual(res_override["kernel"]["budget"], 2_000)
            self.assertEqual(res_override["kernel"]["budget_source"], "cli")
            self.assertEqual(res_override["status"], "green")

    def test_missing_kernel_src_fails_and_uses_default_budget(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            res = audit.audit_kernel_and_zero_copy(root)
            self.assertEqual(res["status"], "fail")
            self.assertEqual(res["kernel"]["budget"], audit.DEFAULT_KERNEL_LINE_BUDGET)
            self.assertEqual(res["kernel"]["budget_source"], "default")

    def test_zero_copy_simd_cache_inventory(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write(root / "kernel/src/lib.rs", _make_lines(100))
            _write(
                root / "servers/sexdisplay/src/glass.rs",
                "#![no_std]\n// zero-copy glass blur using core::arch::x86_64::_mm256_add_epi16\n",
            )
            _write(
                root / "servers/sexdisplay/src/wallpaper_cache.rs",
                "#![no_std]\n// zero-heap LRU cache\n",
            )
            _write(
                root / "servers/sexfiles/src/dentry_cache.rs",
                "// bounded dentry cache\n",
            )
            res = audit.audit_kernel_and_zero_copy(
                root, servers=("sexdisplay", "sexfiles")
            )
            totals = res["zero_copy_inventory"]["totals"]
            self.assertEqual(totals["no_std_modules"], 2)
            self.assertEqual(totals["zero_copy_modules"], 2)
            self.assertEqual(totals["simd_modules"], 1)
            self.assertEqual(totals["cache_modules"], 2)


class TestStaticFontAssetAudit(unittest.TestCase):
    def test_clean_apps_green(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write(root / "apps/hello/Cargo.toml", '[package]\nname = "hello"\n')
            _write(root / "apps/hello/src/main.rs", "fn main() {}\n")
            res = audit.audit_static_font_assets(root)
            self.assertEqual(res["status"], "green")
            self.assertEqual(res["apps_scanned"], 1)
            self.assertEqual(res["direct_font_embeds"], [])
            self.assertEqual(res["bundled_font_cargo_flags"], [])
            self.assertEqual(res["sex_font_consumers"], [])

    def test_detects_direct_embeds_cargo_flags_and_sex_font_duplication(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # Shared font asset on disk (1000 bytes)
            _write_bytes(root / "assets/fonts/Geist.ttf", b"F" * 1000)
            _write_bytes(root / "apps/studio/assets/logo.png", b"P" * 250)

            # crates/sex-font embeds the 1000-byte font statically
            _write(
                root / "crates/sex-font/src/lib.rs",
                'static GEIST: &[u8] = include_bytes!("../../../assets/fonts/Geist.ttf");\n',
            )

            # App 1: direct font embed + non-font embed + default_fonts flag
            _write(
                root / "apps/studio/Cargo.toml",
                '[dependencies]\negui = { version = "0.37", features = ["default_fonts"] }\n',
            )
            _write(
                root / "apps/studio/src/main.rs",
                'static F: &[u8] = include_bytes!("../../../assets/fonts/Geist.ttf");\n'
                'static L: &[u8] = include_bytes!("../assets/logo.png");\n',
            )

            # App 2 & App 3: link sex-font
            for app in ("alpha", "beta", "gamma"):
                _write(
                    root / "apps" / app / "Cargo.toml",
                    '[dependencies]\nsex-font = { path = "../../crates/sex-font" }\n',
                )
                _write(root / "apps" / app / "src" / "main.rs", "fn main() {}\n")

            res = audit.audit_static_font_assets(root)
            self.assertEqual(res["status"], "warn")
            self.assertEqual(res["apps_scanned"], 4)
            self.assertEqual(len(res["direct_font_embeds"]), 1)
            self.assertEqual(res["direct_font_bytes"], 1000)
            self.assertEqual(res["other_asset_embeds_count"], 1)
            self.assertEqual(res["other_asset_embeds_bytes"], 250)
            self.assertEqual(len(res["bundled_font_cargo_flags"]), 1)
            self.assertEqual(res["bundled_font_cargo_flags"][0]["features"], ["default_fonts"])
            self.assertEqual(res["sex_font_consumers"], ["alpha", "beta", "gamma"])
            self.assertEqual(res["shared_font_pool_clients"], [])
            self.assertEqual(res["sex_font_static_bytes"], 1000)
            # 1000 direct + (3 - 1) * 1000 duplicated sex-font = 3000 bytes
            self.assertEqual(res["estimated_shared_font_pool_savings_bytes"], 3000)
            self.assertEqual(res["estimated_shared_font_pool_saved_bytes"], 0)

    def test_shared_font_pool_default_features_false_is_green(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # 1 MiB static font in crates/sex-font
            one_mib = 1024 * 1024
            _write_bytes(root / "assets/fonts/Geist.ttf", b"F" * one_mib)
            _write(
                root / "crates/sex-font/src/lib.rs",
                'static GEIST: &[u8] = include_bytes!("../../../assets/fonts/Geist.ttf");\n',
            )

            # Three apps migrated to SharedFontPool (default-features = false, no bundled-fonts)
            _write(
                root / "apps/jot/Cargo.toml",
                '[package]\nname = "jot"\n[dependencies]\n'
                'sex-font = { path = "../../crates/sex-font", default-features = false }\n',
            )
            _write(root / "apps/jot/src/main.rs", "fn main() {}\n")

            _write(
                root / "apps/filigree/Cargo.toml",
                '[package]\nname = "filigree"\n[dependencies]\n'
                'sex-font = { path = "../../crates/sex-font", default-features = false, features = ["inspect"] }\n',
            )
            _write(root / "apps/filigree/src/main.rs", "fn main() {}\n")

            _write(
                root / "apps/files/Cargo.toml",
                '[package]\nname = "files"\n[dependencies.sex-font]\n'
                'path = "../../crates/sex-font"\ndefault-features = false\n',
            )
            _write(root / "apps/files/src/main.rs", "fn main() {}\n")

            # Single remaining static consumer (<= 1 is allowed -> still GREEN)
            _write(
                root / "apps/bootstrap/Cargo.toml",
                '[package]\nname = "bootstrap"\n[dependencies]\n'
                'sex-font = { path = "../../crates/sex-font" }\n',
            )
            _write(root / "apps/bootstrap/src/main.rs", "fn main() {}\n")

            res = audit.audit_static_font_assets(root)
            self.assertEqual(res["status"], "green")
            self.assertEqual(res["sex_font_consumers"], ["bootstrap"])
            self.assertEqual(res["shared_font_pool_clients"], ["files", "filigree", "jot"])
            self.assertEqual(res["estimated_shared_font_pool_savings_bytes"], 0)
            self.assertEqual(res["estimated_shared_font_pool_saved_bytes"], 3 * one_mib)
            self.assertIn("3 app(s) migrated to SharedFontPool", res["summary"])
            self.assertIn("default-features = false", res["summary"])
            self.assertIn("3.0 MiB saved", res["summary"])

            # Adding a second static consumer or re-enabling bundled-fonts flips back to WARN
            _write(
                root / "apps/legacy/Cargo.toml",
                '[package]\nname = "legacy"\n[dependencies]\n'
                'sex-font = { path = "../../crates/sex-font", default-features = false, features = ["bundled-fonts"] }\n',
            )
            _write(root / "apps/legacy/src/main.rs", "fn main() {}\n")

            res_warn = audit.audit_static_font_assets(root)
            self.assertEqual(res_warn["status"], "warn")
            self.assertEqual(res_warn["sex_font_consumers"], ["bootstrap", "legacy"])
            self.assertEqual(res_warn["shared_font_pool_clients"], ["files", "filigree", "jot"])
            self.assertEqual(len(res_warn["bundled_font_cargo_flags"]), 1)
            self.assertEqual(res_warn["bundled_font_cargo_flags"][0]["app"], "legacy")


class TestCliAndRendering(unittest.TestCase):
    def test_cli_json_markdown_and_strict_exit_code(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _seed_minimal_servers(root)
            _write(root / "kernel/src/lib.rs", _make_lines(500))
            _write(root / "servers/sexnet/src/main.rs", _make_lines(10_200))

            json_out = root / "out/report.json"
            md_out = root / "out/EFFICIENCY_REPORT.md"

            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = audit.main(
                    [
                        "--root",
                        str(root),
                        "--json-out",
                        str(json_out),
                        "--markdown-out",
                        str(md_out),
                        "--strict",
                    ]
                )
            self.assertEqual(rc, 1)
            self.assertTrue(json_out.is_file())
            self.assertTrue(md_out.is_file())

            payload = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(payload["overall_status"], "fail")
            self.assertEqual(payload["sections"]["server_monoliths"]["status"], "fail")

            md_text = md_out.read_text(encoding="utf-8")
            self.assertIn("# SexOS Resource & Architecture Efficiency Report", md_text)
            self.assertIn("### Monoliths Requiring Immediate Split (> 10,000 lines)", md_text)
            self.assertIn("servers/sexnet/src/main.rs", md_text)

    def test_live_repo_smoke_audit(self) -> None:
        report = audit.run_audit(REPO_ROOT)
        self.assertEqual(report["schema_version"], 1)
        monoliths = report["sections"]["server_monoliths"]
        self.assertEqual(monoliths["totals"]["servers_audited"], 8)
        self.assertEqual(monoliths["totals"]["servers_present"], 8)
        self.assertGreater(monoliths["totals"]["module_count"], 100)

        kernel_zc = report["sections"]["kernel_and_zero_copy"]
        self.assertEqual(kernel_zc["kernel"]["budget"], 24_700)
        self.assertGreater(kernel_zc["kernel"]["non_blank_lines"], 20_000)
        self.assertGreater(kernel_zc["zero_copy_inventory"]["totals"]["no_std_modules"], 0)

        fonts = report["sections"]["static_font_assets"]
        self.assertGreater(fonts["apps_scanned"], 50)
        self.assertEqual(fonts["direct_font_embeds"], [])
        self.assertEqual(fonts["sex_font_consumers"], [])
        self.assertGreaterEqual(len(fonts["shared_font_pool_clients"]), 28)
        self.assertEqual(fonts["status"], "green")

        md = audit.render_markdown(report)
        self.assertIn("## 1. Server Monolith Decomposition Tracker", md)
        self.assertIn("## 2. Kernel Budget & Zero-Copy Adoption Inventory", md)
        self.assertIn("## 3. Duplicated Static Font & Asset Audit", md)


if __name__ == "__main__":
    unittest.main()
