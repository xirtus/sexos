#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Wave 19-22 Architecture Invariants Guardrail Suite.

Fast unittest suite enforcing the Wave 19-22 architectural invariants on the
live SexOS repository:
  1. Resource & Architecture Efficiency audit (`scripts/resource_efficiency_audit.py`)
     returns `overall_status == "green"` (`Monoliths=GREEN`, `Kernel=GREEN`,
     `Fonts=GREEN`, 0 direct font embeds, 0 static `sex-font` consumers, and
     >= 28 `SharedFontPool` clients).
  2. All 13 Wave 19-21 unified live pipeline modules exist on disk and are
     non-empty Rust sources.
  3. Fuzz coverage invariants: `ci_fuzz_bin_count >= 49` in
     `.github/workflows/assurance.yml` and `unseeded_targets == 0` across
     `fuzz/fuzz_targets/` and `fuzz/seeds/`.
  4. Zero banned UI terms (`sudo`, `uid 0`, `hotwire`, `inject`) in production
     string literals across the Wave 19-21 Silk Shell, Collar, and Tatami
     Settings source files.
"""
from __future__ import annotations

import re
import sys
import unittest
from pathlib import Path
from typing import List, Tuple

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = ROOT / "scripts"
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import competitive_matrix as cm  # noqa: E402
import resource_efficiency_audit as efficiency_audit  # noqa: E402

MIN_SHARED_FONT_POOL_CLIENTS = 28
MIN_CI_FUZZ_BIN_COUNT = 49

WAVE_19_21_UNIFIED_PIPELINES: Tuple[str, ...] = (
    "servers/sexdisplay/src/live_compositor.rs",
    "servers/sexbell/src/audio_pipeline.rs",
    "servers/sexfiles/src/io_pipeline.rs",
    "servers/silk-shell/src/shell_router.rs",
    "servers/sexnet/src/net_pipeline.rs",
    "apps/kaleidoscope/src/browser_session.rs",
    "apps/play/src/cinema_receiver.rs",
    "apps/tether/src/fabric_session.rs",
    "apps/splicy/src/studio_pipeline.rs",
    "apps/polyamour/src/studio_pipeline.rs",
    "apps/moan/src/studio_pipeline.rs",
    "servers/collar/src/live_enforcer.rs",
    "apps/brootlite/src/cinema_pipeline.rs",
)

WAVE_19_21_UI_FILES: Tuple[str, ...] = (
    "servers/silk-shell/src/shell_router.rs",
    "servers/silk-shell/src/desktop_hub.rs",
    "servers/silk-shell/src/universal_palette.rs",
    "servers/silk-shell/src/quick_settings.rs",
    "servers/collar/src/live_enforcer.rs",
    "servers/collar/src/app_profiles.rs",
    "apps/settings/src/noir_ui.rs",
    "apps/settings/src/profile_sync.rs",
    "apps/settings/src/a11y_settings.rs",
)

BANNED_UI_PATTERNS: Tuple[Tuple[str, re.Pattern[str]], ...] = (
    ("sudo", re.compile(r"\bsudo\b", re.IGNORECASE)),
    ("uid 0", re.compile(r"\buid\s*0\b", re.IGNORECASE)),
    ("hotwire", re.compile(r"\bhotwir(?:e|ed|ing)\b", re.IGNORECASE)),
    ("inject", re.compile(r"\binject(?:ed|ing|ion|s)?\b", re.IGNORECASE)),
)

RAW_STRING_START_RE = re.compile(r'b?r(#*)"')


def strip_cfg_test_sections(source: str) -> str:
    """Return production Rust source with `#[cfg(test)]` modules/items removed."""
    lines = source.splitlines()
    out: List[str] = []
    i = 0
    n = len(lines)
    while i < n:
        if lines[i].strip().startswith("#[cfg(test)]"):
            brace_depth = 0
            seen_brace = False
            while i < n:
                for ch in lines[i]:
                    if ch == "{":
                        brace_depth += 1
                        seen_brace = True
                    elif ch == "}":
                        brace_depth -= 1
                i += 1
                if seen_brace and brace_depth <= 0:
                    break
            continue
        out.append(lines[i])
        i += 1
    return "\n".join(out)


def extract_string_literals_fast(source: str) -> List[Tuple[int, str]]:
    """Linear-time extractor for Rust string/byte-string literals (ignoring comments)."""
    results: List[Tuple[int, str]] = []
    i = 0
    n = len(source)
    line_no = 1
    while i < n:
        ch = source[i]
        if ch == "\n":
            line_no += 1
            i += 1
            continue
        if ch == "/" and i + 1 < n:
            nxt = source[i + 1]
            if nxt == "/":
                nl = source.find("\n", i + 2)
                if nl == -1:
                    break
                i = nl
                continue
            if nxt == "*":
                end = source.find("*/", i + 2)
                if end == -1:
                    break
                line_no += source.count("\n", i, end + 2)
                i = end + 2
                continue
        if ch in ("r", "b"):
            raw_match = RAW_STRING_START_RE.match(source, i)
            if raw_match:
                hashes = raw_match.group(1)
                start_line = line_no
                content_start = raw_match.end()
                closing = '"' + hashes
                end = source.find(closing, content_start)
                if end == -1:
                    break
                results.append((start_line, source[content_start:end]))
                line_no += source.count("\n", i, end + len(closing))
                i = end + len(closing)
                continue
        if ch == '"' or (ch == "b" and i + 1 < n and source[i + 1] == '"'):
            start_line = line_no
            if ch == "b":
                i += 1
            i += 1
            buf: List[str] = []
            while i < n:
                c = source[i]
                if c == "\\":
                    if i + 1 < n:
                        buf.append(source[i : i + 2])
                        if source[i + 1] == "\n":
                            line_no += 1
                        i += 2
                        continue
                if c == '"':
                    i += 1
                    break
                if c == "\n":
                    line_no += 1
                buf.append(c)
                i += 1
            results.append((start_line, "".join(buf)))
            continue
        i += 1
    return results


def find_banned_ui_terms(source: str, rel_path: str) -> List[str]:
    """Scan production Rust string literals for banned UI terms."""
    prod = strip_cfg_test_sections(source)
    violations: List[str] = []
    for line_no, literal in extract_string_literals_fast(prod):
        for label, pattern in BANNED_UI_PATTERNS:
            if pattern.search(literal):
                violations.append(
                    f"{rel_path}:{line_no}: forbidden term `{label}` in string literal {literal!r}"
                )
    return violations


class TestWave22ArchitectureInvariants(unittest.TestCase):
    def test_efficiency_report_all_green_and_font_pool_invariants(self) -> None:
        """EFFICIENCY_REPORT audit must be ALL GREEN with 0 static font bloat and >= 28 SharedFontPool clients."""
        report = efficiency_audit.run_audit(ROOT)
        self.assertEqual(
            report["overall_status"],
            "green",
            f"Expected EFFICIENCY_REPORT overall_status == 'green', got {report['overall_status']!r}",
        )

        monoliths = report["sections"]["server_monoliths"]
        self.assertEqual(monoliths["status"], "green", "Monoliths section must be GREEN")
        self.assertEqual(monoliths["totals"]["monolith_count"], 0, "Expected 0 server monoliths")
        self.assertEqual(monoliths["totals"]["watchlist_count"], 0, "Expected 0 server watchlist files")

        kernel_zc = report["sections"]["kernel_and_zero_copy"]
        self.assertEqual(kernel_zc["status"], "green", "Kernel section must be GREEN")
        self.assertLessEqual(
            kernel_zc["kernel"]["non_blank_lines"],
            kernel_zc["kernel"]["budget"],
            "Kernel non-blank lines exceeded budget",
        )

        fonts = report["sections"]["static_font_assets"]
        self.assertEqual(fonts["status"], "green", "Fonts section must be GREEN")
        self.assertEqual(
            len(fonts["direct_font_embeds"]),
            0,
            f"Expected 0 direct font embeds, found: {fonts['direct_font_embeds']}",
        )
        self.assertEqual(
            len(fonts["sex_font_consumers"]),
            0,
            f"Expected 0 static sex-font consumers, found: {fonts['sex_font_consumers']}",
        )
        self.assertGreaterEqual(
            len(fonts["shared_font_pool_clients"]),
            MIN_SHARED_FONT_POOL_CLIENTS,
            f"Expected >= {MIN_SHARED_FONT_POOL_CLIENTS} SharedFontPool clients, "
            f"got {len(fonts['shared_font_pool_clients'])}",
        )

    def test_wave19_21_unified_live_pipelines_exist_on_disk(self) -> None:
        """All 13 Wave 19-21 unified live pipeline modules must exist and be non-empty."""
        missing: List[str] = []
        empty: List[str] = []
        for rel in WAVE_19_21_UNIFIED_PIPELINES:
            path = ROOT / rel
            if not path.is_file():
                missing.append(rel)
            elif path.stat().st_size == 0:
                empty.append(rel)
        self.assertEqual(missing, [], f"Missing Wave 19-21 unified live pipelines: {missing}")
        self.assertEqual(empty, [], f"Empty Wave 19-21 unified live pipelines: {empty}")

    def test_fuzz_ci_bins_and_zero_unseeded_targets(self) -> None:
        """Assurance CI must check >= 49 fuzz bins and every fuzz target must be seeded."""
        assurance_yml = ROOT / ".github" / "workflows" / "assurance.yml"
        self.assertTrue(assurance_yml.is_file(), "Missing .github/workflows/assurance.yml")

        ci_bins = cm._parse_ci_fuzz_bins(assurance_yml.read_text(encoding="utf-8"))
        self.assertGreaterEqual(
            len(ci_bins),
            MIN_CI_FUZZ_BIN_COUNT,
            f"Expected ci_fuzz_bin_count >= {MIN_CI_FUZZ_BIN_COUNT}, got {len(ci_bins)}",
        )

        total_targets, seeded_targets, total_seeds = cm._scan_fuzz_corpus(ROOT)
        unseeded_targets = total_targets - seeded_targets
        self.assertGreaterEqual(total_targets, MIN_CI_FUZZ_BIN_COUNT)
        self.assertEqual(
            unseeded_targets,
            0,
            f"Expected unseeded_targets == 0, found {unseeded_targets} unseeded of {total_targets}",
        )
        self.assertGreater(total_seeds, 0)

    def test_zero_banned_ui_terms_in_wave19_21_shell_collar_settings(self) -> None:
        """No `sudo`, `uid 0`, `hotwire`, or `inject` in Wave 19-21 shell/collar/settings UI strings."""
        violations: List[str] = []
        for rel in WAVE_19_21_UI_FILES:
            path = ROOT / rel
            self.assertTrue(path.is_file(), f"Missing Wave 19-21 guarded UI file: {rel}")
            violations.extend(find_banned_ui_terms(path.read_text(encoding="utf-8"), rel))
        self.assertEqual(
            violations,
            [],
            "Wave 19-21 UI terminology violation (zero sudo/uid 0/hotwire/inject):\n"
            + "\n".join(violations),
        )

    def test_banned_ui_term_scanner_catches_production_and_ignores_tests(self) -> None:
        """Self-check that the scanner catches banned production literals and ignores comments/tests."""
        sample = (
            '// Comment mentioning sudo and inject is fine\n'
            'pub const OK: &str = "Graft scoped right";\n'
            'pub const BAD_1: &str = "Run sudo now";\n'
            'pub const BAD_2: &str = "Requires uid 0";\n'
            'pub const BAD_3: &str = "Hotwire daemon";\n'
            'pub const BAD_4: &str = "Inject payload";\n'
            '#[cfg(test)]\n'
            'mod tests {\n'
            '    const IGNORED: &str = "sudo uid 0 hotwire inject";\n'
            '}\n'
        )
        hits = find_banned_ui_terms(sample, "synthetic.rs")
        self.assertEqual(len(hits), 4)
        joined = "\n".join(hits)
        for token in ("`sudo`", "`uid 0`", "`hotwire`", "`inject`"):
            self.assertIn(token, joined)


if __name__ == "__main__":
    unittest.main()
