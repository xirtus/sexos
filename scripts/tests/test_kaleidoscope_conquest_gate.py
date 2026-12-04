#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Wave 34 SexOS Kaleidoscope Real-World Web Conquest Gate Suite.

Fast (<1s) unittest suite enforcing SexOS Kaleidoscope Web Conquest invariants
on the live repository:
  1. All 4 WPT conformance test suites exist on disk and contain Rust tests:
     `crates/sex-js/tests/wpt_js_conformance.rs`,
     `crates/sex-html/tests/wpt_html_css_conformance.rs`,
     `crates/sex-http/tests/wpt_http_security.rs`, and
     `crates/sex-gl/tests/wpt_3d_graphics.rs`.
  2. All 29 Waves 30-33 core Kaleidoscope conquest modules exist on disk and
     are wired via `mod` / `pub mod` in their respective `lib.rs`.
  3. Top-20 Site Conquest Harness (`apps/kaleidoscope/src/top20_conquest_harness.rs`)
     defines >= 20 distinct real-world site profiles with unique IDs and domains.
  4. CI fuzzing assurance (`.github/workflows/assurance.yml` + `fuzz/`) has
     >= 73 CI fuzz bins and 100% seeded targets
     (`seeded_fuzz_targets == total_fuzz_targets`).
  5. Zero `unsafe` (`#![forbid(unsafe_code)]` and no `unsafe` items/blocks)
     across all 6 Wave 30-33 pure-Rust web security boundary modules.
"""
from __future__ import annotations

import re
import sys
import unittest
from pathlib import Path
from typing import Dict, List, Tuple

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = ROOT / "scripts"
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import competitive_matrix as cm  # noqa: E402

WPT_CONFORMANCE_SUITES: Tuple[str, ...] = (
    "crates/sex-js/tests/wpt_js_conformance.rs",
    "crates/sex-html/tests/wpt_html_css_conformance.rs",
    "crates/sex-http/tests/wpt_http_security.rs",
    "crates/sex-gl/tests/wpt_3d_graphics.rs",
)

CONQUEST_MODULES_BY_CRATE: Dict[str, Tuple[str, ...]] = {
    "crates/sex-js/src/lib.rs": (
        "es2024_parser",
        "es_stdlib",
        "webcrypto_subtle",
        "wasm_js_bridge",
        "tier2_ssa_jit",
        "event_loop_timers",
    ),
    "crates/sex-html/src/lib.rs": (
        "html5_tree_builder",
        "flexbox_layout",
        "stacking_scroll",
        "css4_selectors_funcs",
        "observers_raf",
        "editing_forms",
    ),
    "crates/sex-font/src/lib.rs": (
        "webfont_woff2",
    ),
    "crates/sex-http/src/lib.rs": (
        "http_cache_compress",
        "web_security_policy",
        "tls13_trust_hsts",
    ),
    "crates/sex-web/src/lib.rs": (
        "oopif_isolation",
        "spa_navigation",
        "client_hints_shields",
        "oauth_auth_flow",
        "webrtc_realtime",
    ),
    "crates/sex-gl/src/lib.rs": (
        "wgsl_webgpu_render",
        "webgl2_glsl300",
        "threejs_scene_graph",
    ),
    "crates/sex-codecs/src/lib.rs": (
        "video_4k60_eme",
        "h264_vp9_nal",
    ),
    "crates/sex-canvas/src/lib.rs": (
        "svg2_canvas2d_gpu",
    ),
    "crates/sex-webaudio/src/lib.rs": (
        "voice_aec_jitter",
    ),
    "apps/kaleidoscope/src/lib.rs": (
        "top20_conquest_harness",
    ),
}

EXPECTED_CONQUEST_MODULE_COUNT = 29
TOP20_HARNESS_PATH = "apps/kaleidoscope/src/top20_conquest_harness.rs"
MIN_TOP20_SITE_PROFILES = 20
MIN_CI_FUZZ_BIN_COUNT = 73

SECURITY_BOUNDARY_MODULES: Tuple[str, ...] = (
    "crates/sex-js/src/webcrypto_subtle.rs",
    "crates/sex-html/src/editing_forms.rs",
    "crates/sex-http/src/web_security_policy.rs",
    "crates/sex-http/src/tls13_trust_hsts.rs",
    "crates/sex-web/src/oopif_isolation.rs",
    "crates/sex-web/src/oauth_auth_flow.rs",
)

UNSAFE_CONSTRUCT_RE = re.compile(r"\bunsafe\s*(?:\{|fn\b|impl\b|trait\b)")
FORBID_UNSAFE_RE = re.compile(r"#!\[forbid\(\s*unsafe_code\s*\)\]")
RUST_TEST_ATTR_RE = re.compile(r"#\[test\]")
TOP20_FN_RE = re.compile(r"pub\s+fn\s+top20_suite\(\)\s*->\s*Vec<Self>\s*\{(.*?)\n    \}", re.S)
SITE_PROFILE_RE = re.compile(
    r"(?:Self|SiteProfile)\s*\{\s*rank:\s*(\d+),\s*id:\s*\"([^\"]+)\",\s*name:\s*\"([^\"]+)\",\s*domain:\s*\"([^\"]+)\"",
    re.S,
)


def parse_top20_site_profiles(source_text: str) -> List[Dict[str, object]]:
    """Extract `(rank, id, name, domain)` site profiles from `top20_suite()`."""
    fn_match = TOP20_FN_RE.search(source_text)
    body = fn_match.group(1) if fn_match else source_text
    profiles: List[Dict[str, object]] = []
    for rank_s, site_id, name, domain in SITE_PROFILE_RE.findall(body):
        profiles.append(
            {
                "rank": int(rank_s),
                "id": site_id,
                "name": name,
                "domain": domain,
            }
        )
    return profiles


def check_forbid_unsafe_code(source_text: str) -> Tuple[bool, List[str]]:
    """Verify `#![forbid(unsafe_code)]` is present and no `unsafe` constructs appear."""
    errors: List[str] = []
    if not FORBID_UNSAFE_RE.search(source_text):
        errors.append("missing `#![forbid(unsafe_code)]` crate/module attribute")

    # Strip single-line comments before checking for `unsafe` constructs.
    code_lines = []
    for line in source_text.splitlines():
        stripped = line.lstrip()
        if stripped.startswith("//"):
            continue
        code_lines.append(line)
    code_only = "\n".join(code_lines)

    match = UNSAFE_CONSTRUCT_RE.search(code_only)
    if match:
        errors.append(f"found forbidden unsafe construct: {match.group(0)!r}")

    return (len(errors) == 0, errors)


class TestKaleidoscopeConquestGate(unittest.TestCase):
    def test_wpt_conformance_suites_exist(self) -> None:
        """All 4 WPT conformance test suites must exist on disk and contain Rust tests."""
        self.assertEqual(len(WPT_CONFORMANCE_SUITES), 4)
        for rel in WPT_CONFORMANCE_SUITES:
            path = ROOT / rel
            self.assertTrue(path.is_file(), f"Missing WPT conformance suite: {rel}")
            self.assertGreater(path.stat().st_size, 0, f"Empty WPT conformance suite: {rel}")
            text = path.read_text(encoding="utf-8")
            test_count = len(RUST_TEST_ATTR_RE.findall(text))
            self.assertGreater(
                test_count,
                0,
                f"WPT conformance suite {rel} contains no #[test] functions",
            )

    def test_wave30_to_33_conquest_modules_exist_and_wired(self) -> None:
        """All 29 Waves 30-33 Kaleidoscope conquest modules must exist and be wired in lib.rs."""
        total_checked = 0
        missing_files: List[str] = []
        unwired_mods: List[str] = []

        for lib_rel, modules in CONQUEST_MODULES_BY_CRATE.items():
            lib_path = ROOT / lib_rel
            self.assertTrue(lib_path.is_file(), f"Missing crate root: {lib_rel}")
            lib_text = lib_path.read_text(encoding="utf-8")
            src_dir = lib_path.parent

            for mod_name in modules:
                total_checked += 1
                mod_file = src_dir / f"{mod_name}.rs"
                if not mod_file.is_file() or mod_file.stat().st_size == 0:
                    missing_files.append(str(mod_file.relative_to(ROOT)))

                mod_decl_re = re.compile(rf"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+{re.escape(mod_name)}\s*;", re.M)
                if not mod_decl_re.search(lib_text):
                    unwired_mods.append(f"{lib_rel} -> {mod_name}")

        self.assertEqual(
            total_checked,
            EXPECTED_CONQUEST_MODULE_COUNT,
            f"Expected {EXPECTED_CONQUEST_MODULE_COUNT} conquest modules, checked {total_checked}",
        )
        self.assertEqual(missing_files, [], f"Missing or empty conquest modules: {missing_files}")
        self.assertEqual(unwired_mods, [], f"Conquest modules not wired in lib.rs: {unwired_mods}")

    def test_top20_conquest_harness_defines_at_least_20_profiles(self) -> None:
        """Top-20 Site Conquest Harness must define >= 20 unique real-world site profiles."""
        harness_path = ROOT / TOP20_HARNESS_PATH
        self.assertTrue(harness_path.is_file(), f"Missing {TOP20_HARNESS_PATH}")
        text = harness_path.read_text(encoding="utf-8")

        profiles = parse_top20_site_profiles(text)
        self.assertGreaterEqual(
            len(profiles),
            MIN_TOP20_SITE_PROFILES,
            f"Expected >= {MIN_TOP20_SITE_PROFILES} real-world site profiles, found {len(profiles)}",
        )

        ids = [str(p["id"]) for p in profiles]
        domains = [str(p["domain"]) for p in profiles]
        self.assertEqual(len(ids), len(set(ids)), "Duplicate site profile IDs in top20_suite()")
        self.assertEqual(len(domains), len(set(domains)), "Duplicate site profile domains in top20_suite()")

    def test_ci_fuzzing_assurance_bins_and_full_seed_coverage(self) -> None:
        """CI fuzzing assurance must have >= 73 CI fuzz bins and 100% seeded targets."""
        assurance_yml = ROOT / ".github" / "workflows" / "assurance.yml"
        self.assertTrue(assurance_yml.is_file(), "Missing .github/workflows/assurance.yml")

        ci_bins = cm._parse_ci_fuzz_bins(assurance_yml.read_text(encoding="utf-8"))
        self.assertGreaterEqual(
            len(ci_bins),
            MIN_CI_FUZZ_BIN_COUNT,
            f"Expected >= {MIN_CI_FUZZ_BIN_COUNT} CI fuzz bins, got {len(ci_bins)}",
        )

        total_fuzz_targets, seeded_fuzz_targets, total_seeds = cm._scan_fuzz_corpus(ROOT)
        self.assertGreaterEqual(
            total_fuzz_targets,
            MIN_CI_FUZZ_BIN_COUNT,
            f"Expected >= {MIN_CI_FUZZ_BIN_COUNT} total fuzz targets, got {total_fuzz_targets}",
        )
        self.assertEqual(
            seeded_fuzz_targets,
            total_fuzz_targets,
            f"Expected 100% seeded fuzz targets ({seeded_fuzz_targets}/{total_fuzz_targets})",
        )
        self.assertGreater(total_seeds, 0, "Expected non-empty fuzz seed corpus")

    def test_security_boundary_modules_forbid_unsafe_code(self) -> None:
        """All 6 Wave 30-33 web security boundary modules must enforce #![forbid(unsafe_code)] with zero unsafe."""
        self.assertEqual(len(SECURITY_BOUNDARY_MODULES), 6)
        failures: List[str] = []
        for rel in SECURITY_BOUNDARY_MODULES:
            path = ROOT / rel
            self.assertTrue(path.is_file(), f"Missing security boundary module: {rel}")
            ok, errs = check_forbid_unsafe_code(path.read_text(encoding="utf-8"))
            if not ok:
                failures.extend(f"{rel}: {err}" for err in errs)
        self.assertEqual(
            failures,
            [],
            "Web security boundary unsafe-code violations:\n" + "\n".join(failures),
        )

    def test_helper_validators_reject_regressions(self) -> None:
        """Self-check: helper validators catch missing forbid(unsafe_code), unsafe blocks, and short profile lists."""
        ok_clean, errs_clean = check_forbid_unsafe_code(
            "#![forbid(unsafe_code)]\n// unsafe {} in comment is fine\npub fn safe() -> u32 { 1 }\n"
        )
        self.assertTrue(ok_clean)
        self.assertEqual(errs_clean, [])

        ok_missing, errs_missing = check_forbid_unsafe_code("pub fn safe() -> u32 { 1 }\n")
        self.assertFalse(ok_missing)
        self.assertTrue(any("forbid(unsafe_code)" in e for e in errs_missing))

        ok_unsafe, errs_unsafe = check_forbid_unsafe_code(
            "#![forbid(unsafe_code)]\npub fn bad() { unsafe { core::hint::unreachable_unchecked() } }\n"
        )
        self.assertFalse(ok_unsafe)
        self.assertTrue(any("unsafe" in e for e in errs_unsafe))

        parsed = parse_top20_site_profiles(
            'pub fn top20_suite() -> Vec<Self> {\n    vec![\n'
            '        Self {\n            rank: 1,\n            id: "a",\n            name: "A",\n            domain: "a.example",\n        },\n'
            '    ]\n    }\n'
        )
        self.assertEqual(len(parsed), 1)
        self.assertEqual(parsed[0]["id"], "a")


if __name__ == "__main__":
    unittest.main()
