#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Wave 29 SexOS 1.0 RC Release Gate Suite.

Fast unittest suite enforcing the SexOS 1.0 Release Candidate (RC) invariants
on the live repository:
  1. `EFFICIENCY_REPORT` live audit (`scripts/resource_efficiency_audit.py`) is
     3/3 ALL-GREEN (`Monoliths=GREEN`, `Kernel=GREEN` with non-blank lines
     <= 24,700, `Fonts=GREEN` with 0 direct embeds, 0 `sex-font` consumers, and
     >= 28 `SharedFontPool` clients).
  2. CI fuzzing assurance (`.github/workflows/assurance.yml` + `fuzz/`) has
     >= 63 CI fuzz bins and 100% seeded targets
     (`seeded_fuzz_targets == total_fuzz_targets`).
  3. Binary size budget registry (`docs/perf/binary_budgets.json`) covers
     >= 31 binaries across `kernel`, `server`, and `app` categories.
  4. Formal verification proof suites (`tests/formal_*.rs` +
     `docs/perf/FORMAL_PROOFS.md`) report >= 8 suites PASS (0 failed) and all
     referenced proof source files exist on disk.
  5. Optional W29 RC artifacts (`docs/perf/LIVE_ISO_MANIFEST.json`,
     `docs/perf/elf_baselines_w29.json`, `docs/perf/benchmarks_w29.json`) are
     skip-tolerant if not yet merged on this branch, and strictly validated as
     passing JSON with zero failures once present on disk.
"""
from __future__ import annotations

import json
import re
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any, Dict, List, Mapping, Sequence, Tuple

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = ROOT / "scripts"
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import competitive_matrix as cm  # noqa: E402
import resource_efficiency_audit as efficiency_audit  # noqa: E402

MAX_KERNEL_NON_BLANK_LINES = 24_700
MIN_SHARED_FONT_POOL_CLIENTS = 28
MIN_CI_FUZZ_BIN_COUNT = 63
MIN_BINARY_BUDGET_COUNT = 31
REQUIRED_BINARY_CATEGORIES = frozenset({"kernel", "server", "app"})
MIN_FORMAL_PROOF_SUITES = 8
MIN_STANDALONE_FORMAL_TESTS = 5

OPTIONAL_W29_RC_ARTIFACTS: Tuple[str, ...] = (
    "docs/perf/LIVE_ISO_MANIFEST.json",
    "docs/perf/elf_baselines_w29.json",
    "docs/perf/benchmarks_w29.json",
)

PASSING_STATUS_VALUES = frozenset(
    {"pass", "passed", "ok", "green", "success", "ready", "verified"}
)
FAILING_STATUS_VALUES = frozenset(
    {"fail", "failed", "error", "red", "broken", "missing", "timeout"}
)
ZERO_FAILURE_COUNT_KEYS = (
    "failed",
    "failures",
    "failed_count",
    "errors",
    "error_count",
    "regressions",
    "budget_violations",
    "violations",
    "failed_suites",
    "failed_tests",
    "failed_benchmarks",
    "missing_binaries",
)
COLLECTION_KEYS = (
    "suites",
    "benchmarks",
    "binaries",
    "checks",
    "artifacts",
    "results",
    "entries",
    "files",
)


def parse_formal_proofs_markdown(text: str) -> Dict[str, Any]:
    """Parse `docs/perf/FORMAL_PROOFS.md` summary metadata and suite table rows."""
    overall_match = re.search(r"Overall Gate:\*\*\s*\*\*([A-Z]+)\*\*", text)
    suites_match = re.search(
        r"Suites:\*\*\s*`(\d+)`\s*/\s*`(\d+)`\s*passed\s*\(`(\d+)`\s*failed\)",
        text,
    )
    proofs_match = re.search(
        r"Proofs:\*\*\s*`(\d+)`\s*passed,\s*`(\d+)`\s*failed,\s*`(\d+)`\s*ignored",
        text,
    )

    rows: List[Dict[str, Any]] = []
    in_table = False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("| Suite | Runner | Source |"):
            in_table = True
            continue
        if in_table:
            if not stripped.startswith("|"):
                break
            parts = [p.strip() for p in stripped.strip("|").split("|")]
            if len(parts) < 8 or parts[0].startswith("---"):
                continue
            rows.append(
                {
                    "suite": parts[0].strip("`"),
                    "runner": parts[1].strip("`"),
                    "source": parts[2].strip("`"),
                    "status": parts[3].replace("*", "").strip().upper(),
                    "passed": int(parts[4]),
                    "failed": int(parts[5]),
                    "ignored": int(parts[6]),
                }
            )

    return {
        "overall_gate": overall_match.group(1) if overall_match else None,
        "suites_passed": int(suites_match.group(1)) if suites_match else 0,
        "suites_total": int(suites_match.group(2)) if suites_match else 0,
        "suites_failed": int(suites_match.group(3)) if suites_match else -1,
        "proofs_passed": int(proofs_match.group(1)) if proofs_match else 0,
        "proofs_failed": int(proofs_match.group(2)) if proofs_match else -1,
        "proofs_ignored": int(proofs_match.group(3)) if proofs_match else 0,
        "rows": rows,
    }


def _check_mapping_for_failures(obj: Mapping[str, Any], prefix: str) -> List[str]:
    """Inspect a JSON object for failing statuses, false pass flags, or non-zero failure counters."""
    errors: List[str] = []

    for status_key in ("overall_status", "status", "gate_status", "result"):
        if status_key in obj and obj[status_key] is not None:
            raw_val = obj[status_key]
            if not isinstance(raw_val, str):
                errors.append(f"{prefix}.{status_key} must be a string, got {type(raw_val).__name__}")
                continue
            norm = raw_val.strip().lower()
            if norm in FAILING_STATUS_VALUES or norm not in PASSING_STATUS_VALUES:
                errors.append(f"{prefix}.{status_key} is not passing: {raw_val!r}")

    for bool_key in ("ok", "passed", "pass"):
        if bool_key in obj and isinstance(obj[bool_key], bool) and not obj[bool_key]:
            errors.append(f"{prefix}.{bool_key} is False")

    for count_key in ZERO_FAILURE_COUNT_KEYS:
        if count_key not in obj or obj[count_key] is None:
            continue
        val = obj[count_key]
        if isinstance(val, bool):
            if val:
                errors.append(f"{prefix}.{count_key} is True")
        elif isinstance(val, (int, float)):
            if val != 0:
                errors.append(f"{prefix}.{count_key} must be 0, got {val}")
        elif isinstance(val, (list, dict)):
            if len(val) > 0:
                errors.append(f"{prefix}.{count_key} must be empty, found {len(val)} entries")

    summary = obj.get("summary")
    if isinstance(summary, Mapping):
        errors.extend(_check_mapping_for_failures(summary, f"{prefix}.summary"))

    for col_key in COLLECTION_KEYS:
        col = obj.get(col_key)
        if isinstance(col, list):
            for idx, item in enumerate(col):
                if isinstance(item, Mapping):
                    errors.extend(_check_mapping_for_failures(item, f"{prefix}.{col_key}[{idx}]"))
        elif isinstance(col, Mapping):
            for item_key, item_val in col.items():
                if isinstance(item_val, Mapping):
                    errors.extend(_check_mapping_for_failures(item_val, f"{prefix}.{col_key}.{item_key}"))

    return errors


def validate_optional_rc_artifact(path: Path) -> Tuple[str, List[str]]:
    """Validate an optional W29 RC JSON artifact.

    Returns:
      - `("skipped", [])` when the file is not yet present on disk.
      - `("passed", [])` when the file is valid non-empty JSON with passing status / zero failures.
      - `("failed", errors)` when present on disk but malformed or reporting failures.
    """
    if not path.is_file():
        return ("skipped", [])

    try:
        raw_text = path.read_text(encoding="utf-8")
        data = json.loads(raw_text)
    except (OSError, json.JSONDecodeError) as exc:
        return ("failed", [f"{path.name}: invalid JSON ({exc})"])

    if not isinstance(data, dict) or not data:
        return ("failed", [f"{path.name}: expected non-empty JSON object"])

    errors = _check_mapping_for_failures(data, path.name)
    if errors:
        return ("failed", errors)
    return ("passed", [])


class TestWave29RcReleaseGate(unittest.TestCase):
    def test_efficiency_report_live_audit_all_green(self) -> None:
        """EFFICIENCY_REPORT live audit must be 3/3 ALL-GREEN with kernel <= 24,700 and >= 28 SharedFontPool clients."""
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
        non_blank = kernel_zc["kernel"]["non_blank_lines"]
        budget = kernel_zc["kernel"]["budget"]
        self.assertLessEqual(
            non_blank,
            MAX_KERNEL_NON_BLANK_LINES,
            f"Kernel non-blank lines ({non_blank}) exceeded RC ceiling ({MAX_KERNEL_NON_BLANK_LINES})",
        )
        self.assertLessEqual(
            non_blank,
            budget,
            f"Kernel non-blank lines ({non_blank}) exceeded guardrail budget ({budget})",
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

    def test_ci_fuzzing_assurance_bins_and_full_seed_coverage(self) -> None:
        """CI fuzzing assurance must have >= 63 CI fuzz bins and 100% seeded targets."""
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

    def test_binary_size_budget_registry_coverage(self) -> None:
        """docs/perf/binary_budgets.json must cover >= 31 binaries across kernel, servers, and apps."""
        budgets_path = ROOT / "docs" / "perf" / "binary_budgets.json"
        self.assertTrue(budgets_path.is_file(), "Missing docs/perf/binary_budgets.json")

        data = json.loads(budgets_path.read_text(encoding="utf-8"))
        self.assertIsInstance(data, dict)
        binaries = data.get("binaries")
        self.assertIsInstance(binaries, dict, "binary_budgets.json must contain a 'binaries' object")
        self.assertGreaterEqual(
            len(binaries),
            MIN_BINARY_BUDGET_COUNT,
            f"Expected >= {MIN_BINARY_BUDGET_COUNT} binaries in binary_budgets.json, got {len(binaries)}",
        )

        seen_categories = set()
        for name, spec in binaries.items():
            self.assertIsInstance(spec, dict, f"Binary {name!r} spec must be a dict")
            category = spec.get("category")
            self.assertIn(
                category,
                REQUIRED_BINARY_CATEGORIES,
                f"Binary {name!r} has invalid category {category!r}",
            )
            seen_categories.add(category)

            paths = spec.get("paths")
            self.assertIsInstance(paths, list, f"Binary {name!r} must declare 'paths' list")
            self.assertGreater(len(paths), 0, f"Binary {name!r} must have at least one ELF path")

            max_total = spec.get("max_total_bytes")
            self.assertIsInstance(max_total, int, f"Binary {name!r} must declare integer max_total_bytes")
            self.assertGreater(max_total, 0, f"Binary {name!r} max_total_bytes must be positive")

        self.assertEqual(
            seen_categories,
            REQUIRED_BINARY_CATEGORIES,
            f"Expected binaries across {sorted(REQUIRED_BINARY_CATEGORIES)}, got {sorted(seen_categories)}",
        )

    def test_formal_verification_proof_suites_pass(self) -> None:
        """Formal verification suites (tests/formal_*.rs + docs/perf/FORMAL_PROOFS.md) must report >= 8 PASS (0 failed)."""
        standalone_files = sorted((ROOT / "tests").glob("formal_*.rs"))
        self.assertGreaterEqual(
            len(standalone_files),
            MIN_STANDALONE_FORMAL_TESTS,
            f"Expected >= {MIN_STANDALONE_FORMAL_TESTS} standalone tests/formal_*.rs files, "
            f"found {len(standalone_files)}",
        )
        for path in standalone_files:
            self.assertGreater(path.stat().st_size, 0, f"Empty formal proof file: {path}")

        report_path = ROOT / "docs" / "perf" / "FORMAL_PROOFS.md"
        self.assertTrue(report_path.is_file(), "Missing docs/perf/FORMAL_PROOFS.md")

        parsed = parse_formal_proofs_markdown(report_path.read_text(encoding="utf-8"))
        self.assertEqual(parsed["overall_gate"], "PASS", "FORMAL_PROOFS.md overall gate must be PASS")
        self.assertGreaterEqual(
            parsed["suites_passed"],
            MIN_FORMAL_PROOF_SUITES,
            f"Expected >= {MIN_FORMAL_PROOF_SUITES} passing formal suites, got {parsed['suites_passed']}",
        )
        self.assertEqual(parsed["suites_failed"], 0, "Expected 0 failed formal proof suites")
        self.assertEqual(parsed["proofs_failed"], 0, "Expected 0 failed formal proofs")
        self.assertGreater(parsed["proofs_passed"], 0, "Expected positive formal proof count")

        rows = parsed["rows"]
        self.assertGreaterEqual(
            len(rows),
            MIN_FORMAL_PROOF_SUITES,
            f"Expected >= {MIN_FORMAL_PROOF_SUITES} suite rows in FORMAL_PROOFS.md, got {len(rows)}",
        )
        for row in rows:
            self.assertEqual(row["status"], "PASS", f"Formal suite {row['suite']!r} is not PASS")
            self.assertEqual(row["failed"], 0, f"Formal suite {row['suite']!r} has non-zero failures")
            self.assertGreater(row["passed"], 0, f"Formal suite {row['suite']!r} has 0 passed proofs")
            src_path = ROOT / row["source"]
            self.assertTrue(src_path.is_file(), f"Missing formal suite source file: {row['source']}")
            self.assertGreater(src_path.stat().st_size, 0, f"Empty formal suite source file: {row['source']}")

    def test_optional_w29_rc_artifacts_on_disk(self) -> None:
        """Optional W29 RC JSON artifacts must be valid passing JSON with zero failures if present."""
        all_errors: List[str] = []
        for rel in OPTIONAL_W29_RC_ARTIFACTS:
            status, errors = validate_optional_rc_artifact(ROOT / rel)
            if status == "failed":
                all_errors.extend(f"{rel}: {err}" for err in errors)
        self.assertEqual(
            all_errors,
            [],
            "Optional W29 RC artifact validation failed:\n" + "\n".join(all_errors),
        )

    def test_optional_w29_rc_artifact_validator_strictness(self) -> None:
        """Self-check: validator skips absent files and strictly rejects malformed or failing RC artifacts."""
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)

            # Missing file -> skip-tolerant
            status, errors = validate_optional_rc_artifact(tmp / "LIVE_ISO_MANIFEST.json")
            self.assertEqual(status, "skipped")
            self.assertEqual(errors, [])

            # Valid passing JSON -> passed
            good = tmp / "benchmarks_w29.json"
            good.write_text(
                json.dumps(
                    {
                        "overall_status": "pass",
                        "summary": {"passed": 12, "failed": 0, "regressions": 0},
                        "benchmarks": [
                            {"name": "ipc_roundtrip", "status": "pass", "failures": 0},
                            {"name": "alpha_over_1080p", "status": "green", "ok": True},
                        ],
                    }
                ),
                encoding="utf-8",
            )
            status, errors = validate_optional_rc_artifact(good)
            self.assertEqual(status, "passed")
            self.assertEqual(errors, [])

            # Malformed JSON -> failed
            bad_json = tmp / "elf_baselines_w29.json"
            bad_json.write_text("{not-valid-json", encoding="utf-8")
            status, errors = validate_optional_rc_artifact(bad_json)
            self.assertEqual(status, "failed")
            self.assertTrue(any("invalid JSON" in e for e in errors))

            # Failing top-level status + non-zero failures -> failed
            failing = tmp / "failing_manifest.json"
            failing.write_text(
                json.dumps(
                    {
                        "overall_status": "fail",
                        "summary": {"failed": 2, "budget_violations": ["sex-kernel"]},
                        "binaries": [{"name": "sex-kernel", "status": "fail", "passed": False}],
                    }
                ),
                encoding="utf-8",
            )
            status, errors = validate_optional_rc_artifact(failing)
            self.assertEqual(status, "failed")
            self.assertGreaterEqual(len(errors), 3)


if __name__ == "__main__":
    unittest.main()
