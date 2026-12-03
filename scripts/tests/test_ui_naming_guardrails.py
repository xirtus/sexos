# SPDX-License-Identifier: GPL-3.0-only
"""Mechanical UI naming, zero-sudo, and theme-sync guardrails for docs/DESIGN_GUARDRAILS.md §6.

Enforces across Collar, Tatami (Settings), Silk Shell, and Weft:
1. Zero `sudo`, `uid 0`, `hotwire`, or `inject` in user-facing UI strings/labels.
2. Canonical SexOS verbs (`graft`, `prune`, `hotswap`, `Reboot`) present in Collar rights,
   Tatami grants pane, and Silk Shell command palette actions.
3. All 5 curated Weft theme presets (`Noir`, `Alabaster`, `Nord`, `Tokyo Night`, `Rose Pine`)
   stay synchronized (variants, labels, slugs, order) across `crates/weft/src/theme.rs` and
   `apps/settings/src/model.rs`.
"""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[2]

COLLAR_CRATE_DIR = ROOT / "crates" / "sex-collar" / "src"
COLLAR_SERVER_DIR = ROOT / "servers" / "collar" / "src"
TATAMI_GRANTS = ROOT / "apps" / "settings" / "src" / "grants.rs"
TATAMI_MODEL = ROOT / "apps" / "settings" / "src" / "model.rs"
SILK_PALETTE_ENGINE = ROOT / "servers" / "silk-shell" / "src" / "palette_engine.rs"
SILK_COLLAR_POLICY = ROOT / "servers" / "silk-shell" / "src" / "collar_policy.rs"
SILK_SPINDLE_TERMINAL = ROOT / "servers" / "silk-shell" / "src" / "spindle_terminal.rs"
WEFT_THEME = ROOT / "crates" / "weft" / "src" / "theme.rs"
DESIGN_GUARDRAILS = ROOT / "docs" / "DESIGN_GUARDRAILS.md"

BANNED_UI_PATTERNS = [
    ("sudo", re.compile(r"\bsudo\b", re.IGNORECASE)),
    ("uid 0", re.compile(r"\buid\s*0\b", re.IGNORECASE)),
    ("hotwire", re.compile(r"\bhotwir(?:e|ed|ing)\b", re.IGNORECASE)),
    ("inject", re.compile(r"\binject(?:ed|ing|ion|s)?\b", re.IGNORECASE)),
]

EXPECTED_THEME_PRESETS = [
    ("Noir", "Noir", "noir"),
    ("Alabaster", "Alabaster", "alabaster"),
    ("Nord", "Nord", "nord"),
    ("TokyoNight", "Tokyo Night", "tokyo-night"),
    ("RosePine", "Rose Pine", "rose-pine"),
]


def strip_cfg_test_sections(source: str) -> str:
    """Return production Rust source with `#[cfg(test)]` modules removed."""
    lines = source.splitlines()
    out: list[str] = []
    i = 0
    n = len(lines)
    while i < n:
        stripped = lines[i].strip()
        if stripped.startswith("#[cfg(test)]"):
            # Advance to opening brace of the test module/item and skip until matching close.
            brace_depth = 0
            seen_brace = False
            while i < n:
                line = lines[i]
                for ch in line:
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


def extract_string_literals(source: str) -> list[tuple[int, str]]:
    """Extract `(line_no, literal_text)` pairs for Rust string & byte-string literals,
    ignoring `//` line comments and `/* ... */` block comments."""
    results: list[tuple[int, str]] = []
    i = 0
    n = len(source)
    line_no = 1
    while i < n:
        ch = source[i]
        if ch == "\n":
            line_no += 1
            i += 1
            continue
        # Line comment
        if ch == "/" and i + 1 < n and source[i + 1] == "/":
            nl = source.find("\n", i)
            if nl == -1:
                break
            i = nl
            continue
        # Block comment
        if ch == "/" and i + 1 < n and source[i + 1] == "*":
            end = source.find("*/", i + 2)
            if end == -1:
                break
            line_no += source[i : end + 2].count("\n")
            i = end + 2
            continue
        # Raw string literal: r"...", r#"..."#, br#"..."#
        raw_match = re.match(r'b?r(#*)"', source[i:])
        if raw_match:
            hashes = raw_match.group(1)
            start_line = line_no
            content_start = i + raw_match.end()
            closing = '"' + hashes
            end = source.find(closing, content_start)
            if end == -1:
                break
            lit = source[content_start:end]
            results.append((start_line, lit))
            line_no += source[i : end + len(closing)].count("\n")
            i = end + len(closing)
            continue
        # Regular or byte string literal: "..." or b"..."
        if ch == '"' or (ch == "b" and i + 1 < n and source[i + 1] == '"'):
            start_line = line_no
            if ch == "b":
                i += 1
            i += 1  # skip opening quote
            buf: list[str] = []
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


def parse_match_arms(source: str, fn_signature: str) -> list[tuple[str, str]]:
    """Extract `(Variant, "string")` pairs from a `match self { ... }` inside `fn_signature`."""
    idx = source.find(fn_signature)
    if idx == -1:
        return []
    brace_start = source.find("{", idx)
    if brace_start == -1:
        return []
    depth = 0
    end = brace_start
    for pos in range(brace_start, len(source)):
        if source[pos] == "{":
            depth += 1
        elif source[pos] == "}":
            depth -= 1
            if depth == 0:
                end = pos
                break
    body = source[brace_start : end + 1]
    return re.findall(r"(?:Self|ThemePreset|SystemTheme)::([A-Za-z0-9_]+)\s*=>\s*\"([^\"]+)\"", body)


def parse_all_const_variants(source: str, enum_name: str) -> list[str]:
    """Extract ordered variant names from `pub const ALL: ... = [ ... ];`."""
    m = re.search(
        rf"impl\s+{enum_name}\s*\{{.*?pub\s+const\s+ALL\s*:[^\]]*\]\s*=\s*&?\[(.*?)\];",
        source,
        re.DOTALL,
    )
    if not m:
        return []
    return re.findall(rf"(?:Self|{enum_name})::([A-Za-z0-9_]+)", m.group(1))


class UiNamingAndZeroSudoGuardrails(unittest.TestCase):
    def _production_ui_files(self) -> list[Path]:
        files: list[Path] = []
        files.extend(sorted(COLLAR_CRATE_DIR.rglob("*.rs")))
        files.extend(sorted(COLLAR_SERVER_DIR.rglob("*.rs")))
        files.extend([TATAMI_GRANTS, SILK_PALETTE_ENGINE, SILK_COLLAR_POLICY])
        return files

    def test_zero_sudo_and_banned_words_in_ui_strings(self):
        """No `sudo`, `uid 0`, `hotwire`, or `inject` in production UI strings/labels."""
        violations: list[str] = []
        for path in self._production_ui_files():
            self.assertTrue(path.exists(), f"missing guarded source file: {path}")
            prod = strip_cfg_test_sections(path.read_text(encoding="utf-8"))
            rel = path.relative_to(ROOT)
            for line_no, literal in extract_string_literals(prod):
                for label, pattern in BANNED_UI_PATTERNS:
                    if pattern.search(literal):
                        violations.append(
                            f"{rel}:{line_no}: forbidden term `{label}` in string literal {literal!r}"
                        )
        self.assertEqual(
            violations,
            [],
            "DESIGN_GUARDRAILS §6 violation (zero sudo/uid 0/hotwire/inject in UI strings):\n"
            + "\n".join(violations),
        )

    def test_canonical_sexos_verbs_in_collar_rights(self):
        """Collar `Right::label()` must expose canonical SexOS verbs: graft, prune, hotswap, Reboot."""
        src = (COLLAR_CRATE_DIR / "lib.rs").read_text(encoding="utf-8")
        arms = dict(parse_match_arms(src, "pub const fn label(self)"))
        self.assertIn("Graft", arms)
        self.assertIn("Update", arms)
        self.assertIn("Power", arms)

        all_labels = " | ".join(arms.values())
        self.assertIn("graft", arms["Graft"].lower(), "Right::Graft label must mention `graft`")
        self.assertIn("prune", arms["Graft"].lower(), "Right::Graft label must mention `prune`")
        self.assertIn("hotswap", arms["Update"].lower(), "Right::Update label must mention `hotswap`")
        self.assertIn("Reboot", arms["Power"], "Right::Power label must use canonical `Reboot`")
        self.assertNotIn("restart", all_labels.lower(), "Collar labels must say Reboot, not Restart")

        # Wire/rules right token for Graft must be canonical `"graft"`.
        as_str_arms = dict(parse_match_arms(src, "pub const fn as_str(self)"))
        self.assertEqual(as_str_arms.get("Graft"), "graft")

    def test_canonical_sexos_verbs_in_tatami_grants_pane(self):
        """Tatami's Collar Rights & Diary pane must use canonical `grafted` / `scoped right` wording."""
        prod = strip_cfg_test_sections(TATAMI_GRANTS.read_text(encoding="utf-8"))
        literals = " ".join(lit for _, lit in extract_string_literals(prod))
        self.assertIn("Collar Rights & Diary", literals)
        self.assertIn("grafted", literals.lower())
        self.assertIn("scoped right", literals.lower())

    def test_canonical_sexos_verbs_in_silk_palette_and_commands(self):
        """Silk Shell palette engine & terminal command defs must use canonical `Reboot` and `Graft`."""
        palette_src = SILK_PALETTE_ENGINE.read_text(encoding="utf-8")
        self.assertIn('"Reboot"', palette_src, "palette_engine.rs must cover canonical `Reboot` action")
        self.assertIn('"Graft"', palette_src, "palette_engine.rs must cover canonical `Graft` action")

        if SILK_SPINDLE_TERMINAL.exists():
            term_prod = strip_cfg_test_sections(SILK_SPINDLE_TERMINAL.read_text(encoding="utf-8"))
            self.assertIn(
                'name: "Reboot"',
                term_prod,
                "Silk Shell CommandDef for Restart must display canonical `Reboot`",
            )

    def test_weft_and_tatami_theme_presets_stay_synchronized(self):
        """All 5 curated Weft theme presets must match Tatami's SystemTheme in order, labels, and slugs."""
        weft_src = strip_cfg_test_sections(WEFT_THEME.read_text(encoding="utf-8"))
        tatami_src = strip_cfg_test_sections(TATAMI_MODEL.read_text(encoding="utf-8"))

        weft_all = parse_all_const_variants(weft_src, "ThemePreset")
        tatami_all = parse_all_const_variants(tatami_src, "SystemTheme")

        expected_variants = [v for v, _, _ in EXPECTED_THEME_PRESETS]
        expected_labels = [(v, lbl) for v, lbl, _ in EXPECTED_THEME_PRESETS]
        expected_slugs = [(v, slug) for v, _, slug in EXPECTED_THEME_PRESETS]

        self.assertEqual(weft_all, expected_variants, "Weft ThemePreset::ALL drifted from the 5 curated presets")
        self.assertEqual(tatami_all, expected_variants, "Tatami SystemTheme::ALL drifted from the 5 curated presets")

        weft_labels = parse_match_arms(weft_src, "pub const fn label(self)")
        tatami_labels = parse_match_arms(tatami_src, "pub const fn label(self)")
        self.assertEqual(weft_labels, expected_labels, "Weft ThemePreset::label() drifted")
        self.assertEqual(tatami_labels, expected_labels, "Tatami SystemTheme::label() drifted")
        self.assertEqual(weft_labels, tatami_labels, "Weft and Tatami theme display labels are out of sync")

        weft_slugs = parse_match_arms(weft_src, "pub const fn name(self)")
        tatami_slugs = parse_match_arms(tatami_src, "pub const fn slug(self)")
        self.assertEqual(weft_slugs, expected_slugs, "Weft ThemePreset::name() slugs drifted")
        self.assertEqual(tatami_slugs, expected_slugs, "Tatami SystemTheme::slug() slugs drifted")
        self.assertEqual(weft_slugs, tatami_slugs, "Weft and Tatami theme slugs are out of sync")

    def test_design_guardrails_section_6_present(self):
        """Verify docs/DESIGN_GUARDRAILS.md §6 still defines the canonical terminology contract."""
        doc = DESIGN_GUARDRAILS.read_text(encoding="utf-8")
        self.assertIn("## 6. Names follow the SexOS themes", doc)
        for token in ("**Graft**", "**Prune**", "**Hotswap**", "**Reboot**", '"inject"', '"hotwire"'):
            self.assertIn(token, doc, f"DESIGN_GUARDRAILS.md §6 missing {token}")


if __name__ == "__main__":
    unittest.main()
