#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for scripts/run_formal_proofs.py."""
from __future__ import annotations

import io
import json
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

import run_formal_proofs as fp  # noqa: E402


EXPECTED_SUITE_IDS = (
    "kernel-invariants",
    "zc-transport",
    "sexfiles-aead-btree",
    "patchwork-delta-trust",
    "sexnet-security",
    "collar-zero-trust",
    "web-origin-isolation",
    "wasm-guard-elision",
    "w24-w28-invariants",
    "kaleidoscope-conquest",
    "chaos-plumbing-invariants",
    "aarch64-supply-chain",
)


class TestFormalSuiteRegistry(unittest.TestCase):
    def test_registers_all_twelve_suites(self) -> None:
        self.assertEqual(len(fp.FORMAL_SUITES), 12)
        ids = tuple(s.suite_id for s in fp.FORMAL_SUITES)
        self.assertEqual(len(ids), len(set(ids)), "Suite IDs must be unique")
        self.assertEqual(ids, EXPECTED_SUITE_IDS)

        rustc_suites = [s for s in fp.FORMAL_SUITES if s.runner == "rustc"]
        cargo_suites = [s for s in fp.FORMAL_SUITES if s.runner == "cargo"]
        self.assertEqual(len(rustc_suites), 9)
        self.assertEqual(len(cargo_suites), 3)

    def test_w24_w28_invariants_suite_metadata(self) -> None:
        suite = next(s for s in fp.FORMAL_SUITES if s.suite_id == "w24-w28-invariants")
        self.assertEqual(suite.source_path, "tests/formal_w24_w28_invariants.rs")
        self.assertEqual(suite.runner, "rustc")
        self.assertEqual(suite.cargo_args, ())
        self.assertEqual(
            suite.command_display(),
            "rustc --edition=2021 --test tests/formal_w24_w28_invariants.rs",
        )
        for token in ("sex-archive", "sex-wasm", "sexfiles", "collar", "pdf_redact"):
            self.assertIn(token, suite.description)

    def test_kaleidoscope_conquest_suite_metadata(self) -> None:
        suite = next(s for s in fp.FORMAL_SUITES if s.suite_id == "kaleidoscope-conquest")
        self.assertEqual(suite.source_path, "tests/formal_kaleidoscope_conquest.rs")
        self.assertEqual(suite.runner, "rustc")
        self.assertEqual(suite.cargo_args, ())
        self.assertEqual(
            suite.command_display(),
            "rustc --edition=2021 --test tests/formal_kaleidoscope_conquest.rs",
        )
        for token in (
            "webcrypto_subtle",
            "editing_forms",
            "web_security_policy",
            "tls13_trust_hsts",
            "oopif_isolation",
        ):
            self.assertIn(token, suite.description)

    def test_chaos_plumbing_invariants_suite_metadata(self) -> None:
        suite = next(s for s in fp.FORMAL_SUITES if s.suite_id == "chaos-plumbing-invariants")
        self.assertEqual(suite.source_path, "tests/formal_chaos_ota_invariants.rs")
        self.assertEqual(suite.runner, "rustc")
        self.assertEqual(suite.cargo_args, ())
        self.assertEqual(
            suite.command_display(),
            "rustc --edition=2021 --test tests/formal_chaos_ota_invariants.rs",
        )
        for token in (
            "web_storage_store",
            "webrtc_voice_bridge",
            "kaleidoscope_transport",
            "webgpu_surface_bridge",
            "x9_wireguard_tunnel",
        ):
            self.assertIn(token, suite.description)

    def test_aarch64_supply_chain_suite_metadata(self) -> None:
        suite = next(s for s in fp.FORMAL_SUITES if s.suite_id == "aarch64-supply-chain")
        self.assertEqual(suite.source_path, "tests/formal_aarch64_and_supply_chain.rs")
        self.assertEqual(suite.runner, "rustc")
        self.assertEqual(suite.cargo_args, ())
        self.assertEqual(
            suite.command_display(),
            "rustc --edition=2021 --test tests/formal_aarch64_and_supply_chain.rs",
        )
        for token in (
            "paging_mmu",
            "virtio_mmio",
            "dtb_boot",
            "registry_mirror",
            "ota_delta_server",
        ):
            self.assertIn(token, suite.description)

    def test_all_registered_suite_sources_present_on_disk(self) -> None:
        for suite in fp.FORMAL_SUITES:
            self.assertTrue(
                (ROOT / suite.source_path).is_file(),
                f"Expected formal suite source to exist: {suite.source_path}",
            )


class TestCliListAndFiltering(unittest.TestCase):
    def test_list_flag_outputs_all_twelve_suites(self) -> None:
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = fp.main(["--list"])
        self.assertEqual(rc, 0)
        lines = [line for line in buf.getvalue().splitlines() if line.strip()]
        self.assertEqual(len(lines), 12)
        output = buf.getvalue()
        for suite in fp.FORMAL_SUITES:
            self.assertIn(suite.suite_id, output)
            self.assertIn(suite.source_path, output)
        self.assertIn("kaleidoscope-conquest", output)
        self.assertIn("chaos-plumbing-invariants", output)
        self.assertIn("aarch64-supply-chain", output)
        self.assertIn("[rustc]", output)
        self.assertIn("tests/formal_kaleidoscope_conquest.rs", output)
        self.assertIn("tests/formal_chaos_ota_invariants.rs", output)
        self.assertIn("tests/formal_aarch64_and_supply_chain.rs", output)

    def test_unknown_suite_returns_exit_code_2(self) -> None:
        stderr = io.StringIO()
        with redirect_stderr(stderr):
            rc = fp.main(["--suite", "nonexistent-suite"])
        self.assertEqual(rc, 2)
        err_text = stderr.getvalue()
        self.assertIn("unknown suite id(s): nonexistent-suite", err_text)
        self.assertIn("w24-w28-invariants", err_text)
        self.assertIn("kaleidoscope-conquest", err_text)
        self.assertIn("chaos-plumbing-invariants", err_text)
        self.assertIn("aarch64-supply-chain", err_text)

    def test_duplicate_suite_flags_are_deduplicated(self) -> None:
        executed: list[str] = []

        def fake_run_suite(suite: fp.FormalSuite, root: Path, temp_dir: Path, timeout_s: float) -> fp.SuiteResult:
            executed.append(suite.suite_id)
            return fp.SuiteResult(
                suite_id=suite.suite_id,
                name=suite.name,
                source_path=suite.source_path,
                runner=suite.runner,
                command=suite.command_display(),
                status="PASS",
                passed=5,
                failed=0,
                ignored=0,
                measured=0,
                filtered_out=0,
                duration_s=0.12,
                compile_s=0.08,
                exec_s=0.04,
                returncode=0,
            )

        stdout = io.StringIO()
        with mock.patch.object(fp, "run_suite", side_effect=fake_run_suite), redirect_stdout(stdout):
            rc = fp.main(["--suite", "w24-w28-invariants", "--suite", "w24-w28-invariants"])
        self.assertEqual(rc, 0)
        self.assertEqual(executed, ["w24-w28-invariants"])


class TestOutputParsing(unittest.TestCase):
    def test_parse_single_ok_summary(self) -> None:
        sample = (
            "running 12 tests\n"
            "test zip_slip_rejected ... ok\n"
            "test result: ok. 12 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.03s\n"
        )
        matches, passed, failed, ignored, measured, filtered, any_failed = fp.parse_rust_test_output(sample)
        self.assertEqual(matches, 1)
        self.assertEqual(passed, 12)
        self.assertEqual(failed, 0)
        self.assertEqual(ignored, 1)
        self.assertEqual(measured, 0)
        self.assertEqual(filtered, 0)
        self.assertFalse(any_failed)

    def test_parse_multiple_summary_lines_accumulates(self) -> None:
        sample = (
            "test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
            "test result: FAILED. 3 passed; 2 failed; 1 ignored; 0 measured; 4 filtered out\n"
        )
        matches, passed, failed, ignored, measured, filtered, any_failed = fp.parse_rust_test_output(sample)
        self.assertEqual(matches, 2)
        self.assertEqual(passed, 10)
        self.assertEqual(failed, 2)
        self.assertEqual(ignored, 1)
        self.assertEqual(measured, 0)
        self.assertEqual(filtered, 4)
        self.assertTrue(any_failed)

    def test_parse_no_summary_lines(self) -> None:
        matches, passed, failed, ignored, measured, filtered, any_failed = fp.parse_rust_test_output(
            "compiling foo v0.1.0\n"
        )
        self.assertEqual(matches, 0)
        self.assertEqual(passed, 0)
        self.assertEqual(failed, 0)
        self.assertFalse(any_failed)


class TestRunSuite(unittest.TestCase):
    def test_missing_source_file_fails_cleanly(self) -> None:
        suite = next(s for s in fp.FORMAL_SUITES if s.suite_id == "w24-w28-invariants")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            root.mkdir()
            temp_dir = Path(tmp) / "bin"
            temp_dir.mkdir()
            result = fp.run_suite(suite, root=root, temp_dir=temp_dir, timeout_s=30.0)
        self.assertEqual(result.status, "FAIL")
        self.assertEqual(result.returncode, 2)
        self.assertIn("missing source file", result.error)
        self.assertIn("tests/formal_w24_w28_invariants.rs", result.error)

    def test_rustc_suite_success_with_mocked_subprocess(self) -> None:
        suite = next(s for s in fp.FORMAL_SUITES if s.suite_id == "w24-w28-invariants")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            src = root / suite.source_path
            src.parent.mkdir(parents=True, exist_ok=True)
            src.write_text("#[test] fn placeholder() {}\n", encoding="utf-8")
            temp_dir = Path(tmp) / "bin"
            temp_dir.mkdir()

            compile_proc = subprocess.CompletedProcess(args=["rustc"], returncode=0, stdout="", stderr="")
            exec_proc = subprocess.CompletedProcess(
                args=["formal_w24_w28_invariants"],
                returncode=0,
                stdout="test result: ok. 15 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s\n",
                stderr="",
            )
            with mock.patch.object(subprocess, "run", side_effect=[compile_proc, exec_proc]) as mocked_run:
                result = fp.run_suite(suite, root=root, temp_dir=temp_dir, timeout_s=30.0)

            self.assertEqual(mocked_run.call_count, 2)
            compile_cmd = mocked_run.call_args_list[0].args[0]
            self.assertEqual(compile_cmd[:3], ["rustc", "--edition=2021", "--test"])
            self.assertEqual(result.status, "PASS")
            self.assertEqual(result.passed, 15)
            self.assertEqual(result.failed, 0)
            self.assertEqual(result.error, "")

    def test_rustc_compile_failure_reports_error_and_tail(self) -> None:
        suite = next(s for s in fp.FORMAL_SUITES if s.suite_id == "w24-w28-invariants")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            src = root / suite.source_path
            src.parent.mkdir(parents=True, exist_ok=True)
            src.write_text("fn broken( {}\n", encoding="utf-8")
            temp_dir = Path(tmp) / "bin"
            temp_dir.mkdir()

            compile_proc = subprocess.CompletedProcess(
                args=["rustc"],
                returncode=1,
                stdout="",
                stderr="error: expected identifier, found `{`\n",
            )
            with mock.patch.object(subprocess, "run", return_value=compile_proc):
                result = fp.run_suite(suite, root=root, temp_dir=temp_dir, timeout_s=30.0)

            self.assertEqual(result.status, "FAIL")
            self.assertEqual(result.returncode, 1)
            self.assertIn("rustc compile failed", result.error)
            self.assertIn("expected identifier", result.output_tail)


class TestReporting(unittest.TestCase):
    def _sample_results(self, fail_last: bool = False) -> list[fp.SuiteResult]:
        results: list[fp.SuiteResult] = []
        for idx, suite in enumerate(fp.FORMAL_SUITES):
            is_fail = fail_last and idx == len(fp.FORMAL_SUITES) - 1
            results.append(
                fp.SuiteResult(
                    suite_id=suite.suite_id,
                    name=suite.name,
                    source_path=suite.source_path,
                    runner=suite.runner,
                    command=suite.command_display(),
                    status="FAIL" if is_fail else "PASS",
                    passed=0 if is_fail else 10,
                    failed=1 if is_fail else 0,
                    ignored=0,
                    measured=0,
                    filtered_out=0,
                    duration_s=0.25,
                    compile_s=0.15 if suite.runner == "rustc" else 0.0,
                    exec_s=0.10,
                    returncode=101 if is_fail else 0,
                    error="1 proof(s) failed" if is_fail else "",
                    output_tail="thread 'test_x' panicked" if is_fail else "",
                )
            )
        return results

    def test_render_markdown_all_pass_twelve_suites(self) -> None:
        results = self._sample_results(fail_last=False)
        md = fp.render_markdown(
            results=results,
            total_duration_s=3.00,
            branch="next-wave/w39-l2-formal-aarch64-pkg",
            commit="abc1234",
            generated_at="2026-12-03T00:00:00Z",
        )
        self.assertIn("- **Overall Gate:** **PASS**", md)
        self.assertIn("- **Suites:** `12` / `12` passed (`0` failed)", md)
        self.assertIn("- **Proofs:** `120` passed, `0` failed, `0` ignored", md)
        self.assertIn("| `kaleidoscope-conquest` | `rustc --edition=2021 --test` | `tests/formal_kaleidoscope_conquest.rs` | **PASS** | 10 | 0 | 0 | 0.25 |", md)
        self.assertIn("| `chaos-plumbing-invariants` | `rustc --edition=2021 --test` | `tests/formal_chaos_ota_invariants.rs` | **PASS** | 10 | 0 | 0 | 0.25 |", md)
        self.assertIn("| `aarch64-supply-chain` | `rustc --edition=2021 --test` | `tests/formal_aarch64_and_supply_chain.rs` | **PASS** | 10 | 0 | 0 | 0.25 |", md)
        self.assertNotIn("## Failures", md)

    def test_render_markdown_with_failure_section(self) -> None:
        results = self._sample_results(fail_last=True)
        md = fp.render_markdown(
            results=results,
            total_duration_s=3.00,
            branch="main",
            commit="deadbee",
            generated_at="2026-12-03T00:00:00Z",
        )
        self.assertIn("- **Overall Gate:** **FAIL**", md)
        self.assertIn("- **Suites:** `11` / `12` passed (`1` failed)", md)
        self.assertIn("## Failures", md)
        self.assertIn("### `aarch64-supply-chain` — 1 proof(s) failed", md)
        self.assertIn("thread 'test_x' panicked", md)

    def test_build_json_payload_and_cli_report_files(self) -> None:
        results = self._sample_results(fail_last=False)
        payload = fp.build_json_payload(
            results=results,
            total_duration_s=3.00,
            branch="main",
            commit="1234567",
            generated_at="2026-12-03T00:00:00Z",
        )
        self.assertEqual(payload["schema_version"], fp.SCHEMA_VERSION)
        self.assertEqual(payload["overall_status"], "PASS")
        self.assertEqual(payload["suites_total"], 12)
        self.assertEqual(payload["suites_passed"], 12)
        self.assertEqual(payload["suites_failed"], 0)
        self.assertEqual(payload["proofs_passed"], 120)
        self.assertEqual(len(payload["suites"]), 12)
        self.assertEqual(payload["suites"][-1]["suite_id"], "aarch64-supply-chain")

        with tempfile.TemporaryDirectory() as tmp:
            md_out = Path(tmp) / "out" / "report.md"
            json_out = Path(tmp) / "out" / "report.json"

            def fake_run_suite(suite: fp.FormalSuite, root: Path, temp_dir: Path, timeout_s: float) -> fp.SuiteResult:
                return fp.SuiteResult(
                    suite_id=suite.suite_id,
                    name=suite.name,
                    source_path=suite.source_path,
                    runner=suite.runner,
                    command=suite.command_display(),
                    status="PASS",
                    passed=8,
                    failed=0,
                    ignored=0,
                    measured=0,
                    filtered_out=0,
                    duration_s=0.10,
                    compile_s=0.05,
                    exec_s=0.05,
                    returncode=0,
                )

            stdout = io.StringIO()
            with mock.patch.object(fp, "run_suite", side_effect=fake_run_suite), redirect_stdout(stdout):
                rc = fp.main(
                    [
                        "--markdown-out",
                        str(md_out),
                        "--json-out",
                        str(json_out),
                    ]
                )

            self.assertEqual(rc, 0)
            self.assertTrue(md_out.is_file())
            self.assertTrue(json_out.is_file())
            md_text = md_out.read_text(encoding="utf-8")
            self.assertIn("`12` / `12` passed", md_text)
            self.assertIn("`kaleidoscope-conquest`", md_text)
            self.assertIn("`chaos-plumbing-invariants`", md_text)
            self.assertIn("`aarch64-supply-chain`", md_text)
            json_data = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(json_data["suites_total"], 12)
            self.assertEqual(json_data["overall_status"], "PASS")


if __name__ == "__main__":
    unittest.main()
