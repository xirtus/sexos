#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Source-level crash-recovery, watchdog, fail-closed revocation, and fuzz-gate matrix.

Audits the crash-recovery invariants across core SexOS organs:
  - kernel/src/service_restart.rs
  - servers/silk-shell/src/app_lifecycle.rs
  - servers/sexdisplay/src/surface_lifecycle.rs
  - servers/sexfiles/src/fs_service.rs & trampoline.rs
  - servers/sexnet/src/main.rs
  - servers/collar/src/service.rs, main.rs, protocol.rs
  - fuzz/Cargo.toml, fuzz/fuzz_targets/, fuzz/seeds/, .github/workflows/assurance.yml
"""

import re
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent


def read_text(rel_path: str) -> str:
    path = REPO_ROOT / rel_path
    if not path.is_file():
        raise AssertionError(f"Expected file not found: {rel_path}")
    return path.read_text(encoding="utf-8")


def strip_rust_cfg_test(src: str) -> str:
    """Return production Rust source before any `#[cfg(test)]` module."""
    match = re.search(r"^\s*#\[cfg\(test\)\]", src, flags=re.MULTILINE)
    return src[: match.start()] if match else src


def strip_rust_comments(src: str) -> str:
    """Strip single-line `//` comments for conservative token checks."""
    return re.sub(r"//[^\n]*", "", src)


class TestKernelServiceRestartAndWatchdog(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.src = read_text("kernel/src/service_restart.rs")

    def test_crash_loop_cap_and_give_up_teardown(self):
        self.assertIn("const MAX_RESTARTS: u32 = 8;", self.src)
        self.assertIn("const CRASH_LOOP_TICKS: u64 = 60_000;", self.src)
        self.assertRegex(self.src, r"LOOP\[index\]\.load\(Ordering::Relaxed\)\s*>=\s*MAX_RESTARTS")
        self.assertIn("GAVE_UP[index].store(true, Ordering::Relaxed);", self.src)
        self.assertIn("teardown_pd(s.pd, sex_pdx::endpoint::E_CLOSED)", self.src)
        self.assertIn("crate::crash_log::service(s.pd, MAX_RESTARTS, true);", self.src)

    def test_driver_and_desk_hang_watchdogs(self):
        self.assertIn("pub(crate) fn hang_limit(pd: u32) -> u64", self.src)
        self.assertIn("DRIVE_PD => 45_000", self.src)
        self.assertIn("INPUT_PD | USB_PD | BELL_PD | NET_PD => 10_000", self.src)
        self.assertIn("pub(crate) fn desk_limit(pd: u32) -> u64", self.src)
        self.assertIn("FILES_PD | DISPLAY_PD | SHELL_PD", self.src)
        self.assertIn("pub(crate) fn desk_verdict(", self.src)
        self.assertIn("Desk::Hung", self.src)
        self.assertIn("[service.hung]", self.src)

    def test_pre_restart_quiescence_and_clean_rearm(self):
        for symbol in (
            "DOWN.fetch_or(1 << s.pd, Ordering::AcqRel);",
            "crate::scheduler::purge_handoff_for_pd(s.pd);",
            "crate::program_workers::end(s.pd);",
            "teardown_pd(s.pd, sex_pdx::endpoint::E_RESTARTED)",
            "crate::pci_command::quiesce(pd);",
            "crate::iommu::revoke(s.pd);",
            "crate::device_irq::reset_begin(s.pd)",
            "crate::device_irq::reset_end(s.pd);",
            "sex_pdx::crash_log::PEER_RESTARTED",
            "pd.inbox.clear()",
            "if s.pd == SHELL_PD { request_end(DISPLAY_PD); }",
        ):
            self.assertIn(symbol, self.src, f"missing kernel restart invariant: {symbol}")

    def test_desktop_give_up_stops_machine(self):
        self.assertIn("const DESKTOP: [u32; 2] = [DISPLAY_PD, SHELL_PD];", self.src)
        self.assertIn("DESKTOP_STOPPED.swap(true, Ordering::AcqRel)", self.src)
        self.assertIn("crate::console::stop(", self.src)


class TestSilkShellLifecycleRecovery(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.src = read_text("servers/silk-shell/src/app_lifecycle.rs")

    def test_handles_reborn_and_exit_notices(self):
        self.assertIn("sex_pdx::app_lifecycle::OP_APP_REBORN", self.src)
        self.assertIn("shell_program_reborn(msg)", self.src)
        self.assertIn("sex_pdx::app_lifecycle::ack(entry.slot,task)", self.src)
        self.assertIn("[shell.app.reborn.ack]", self.src)
        self.assertIn("sex_pdx::app_lifecycle::OP_APP_EXIT", self.src)

    def test_restart_aware_boot_init_and_stale_state_retirement(self):
        self.assertIn("if sex_pdx::crash_log::restarts() > 0 { return; }", self.src)
        self.assertIn("autofill_routes::retire(", self.src)
        self.assertIn("CLIPBOARD.retire(publication.owner)", self.src)
        self.assertIn("APP_INPUT.retire(publication.owner)", self.src)
        self.assertIn("CLIPBOARD_INTAKE.retire(publication.owner)", self.src)
        self.assertIn("sex_pdx::app_lifecycle::force_end(", self.src)


class TestSexDisplaySurfaceLifecycle(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.src = read_text("servers/sexdisplay/src/surface_lifecycle.rs")

    def test_four_phase_tombstone_and_reborn_fence(self):
        self.assertIn("pub enum Phase { Live, Prepared, Committed, Acknowledged }", self.src)
        self.assertIn("entry.phase = Phase::Prepared;", self.src)
        self.assertIn("surface.erase_selection();", self.src)
        self.assertIn("*surface = SURFACE_EMPTY;", self.src)
        self.assertIn("refs.cursor_under_valid = false;", self.src)
        self.assertIn("if entry.phase != Phase::Acknowledged { return None; }", self.src)
        self.assertIn("pub fn reborn(&mut self, target: u32, task: u32)", self.src)
        self.assertIn("if sid == 0 || !self.caller_live(caller) || !self.sid_live(sid) { return Admission::Denied; }", self.src)


class TestSexFilesRecoveryInvariants(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.fs_src = read_text("servers/sexfiles/src/fs_service.rs")
        cls.tramp_src = read_text("servers/sexfiles/src/trampoline.rs")

    def test_trampoline_reborn_and_exit_cleanup(self):
        self.assertIn("app_custody.reborn(", self.src_tramp)
        self.assertIn("[files.app.reborn.ack]", self.src_tramp)
        self.assertIn("sex_pdx::app_lifecycle::OP_APP_EXIT", self.src_tramp)
        for retire_call in (
            "crate::restricted_io::retire(",
            "history.retire(",
            "probes.retire(",
            "crate::recording_runtime::retire(",
            "documents.retire(",
            "vfs::retire_app_subject(",
            "if app_custody.is_retired(caller) { continue; }",
        ):
            self.assertIn(retire_call, self.src_tramp)

    @property
    def src_tramp(self) -> str:
        return self.tramp_src

    def test_fs_service_cache_invalidation_and_grant_revocation(self):
        self.assertIn("if matches!(state, State::Ready(_)) { forget_stats(None); }", self.fs_src)
        self.assertIn("pub fn revoke_under(prefix: &[u8]) -> usize", self.fs_src)
        self.assertIn("[files.media.revoked]", self.fs_src)
        self.assertIn("if fs.has_changes()", self.fs_src)


class TestSexNetRecoveryInvariants(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.src = read_text("servers/sexnet/src/main.rs")

    def test_reborn_and_exit_retire_all_per_app_state(self):
        self.assertIn("app_custody.reborn(", self.src)
        self.assertIn("[net.app.reborn.ack]", self.src)
        self.assertIn("sex_pdx::app_lifecycle::OP_APP_EXIT", self.src)
        for retire_call in (
            "outbound.retire(",
            "web.retire(",
            "dns.retire(",
            "seed.retire(",
            "clock.retire(",
            "trust.retire(",
            "source_denials.retire(",
            "[net.app.cleanup.ack]",
        ):
            self.assertIn(retire_call, self.src, f"missing sexnet exit cleanup: {retire_call}")

    def test_restricted_denial_enforced_before_dispatch(self):
        self.assertIn("if restricted::denied(req.caller_pd)", self.src)


class TestCollarFailClosedAndPanicFreeIPC(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.main_src = read_text("servers/collar/src/main.rs")
        cls.svc_src = read_text("servers/collar/src/service.rs")
        cls.proto_src = read_text("servers/collar/src/protocol.rs")

    def test_no_panicking_unwrap_or_expect_in_collar_ipc_or_production_code(self):
        panic_re = re.compile(r"\.(unwrap|expect)\s*\(")
        for name, raw in (
            ("servers/collar/src/main.rs", self.main_src),
            ("servers/collar/src/protocol.rs", self.proto_src),
            ("servers/collar/src/service.rs", strip_rust_cfg_test(self.svc_src)),
        ):
            code = strip_rust_comments(raw)
            matches = panic_re.findall(code)
            self.assertEqual(
                matches,
                [],
                f"{name} must not call panicking .unwrap()/.expect() in untrusted IPC/service paths",
            )

    def test_collar_exit_revocation_and_fail_closed_invariants(self):
        self.assertIn("sex_pdx::app_lifecycle::OP_APP_EXIT", self.main_src)
        self.assertIn("service.revoke_pd(notice.target_pd, now)", self.main_src)
        self.assertIn("OP_COLLAR_REVOKE", self.main_src)
        self.assertIn("pub fn revoke_run(", self.svc_src)
        self.assertIn("pub fn revoke_pd(", self.svc_src)
        self.assertIn("pub fn sweep_expired(", self.svc_src)
        self.assertIn("DenyReason::DiaryFailure", self.svc_src)
        self.assertIn("DenyReason::UnauthorizedApprover", self.svc_src)
        self.assertIn("if self.rule_denies(right, target, run, now)", self.svc_src)
        self.assertIn("let parsed = parse_rules(rules_text)?;", self.svc_src)


class TestWave2FuzzAndAssuranceWiring(unittest.TestCase):
    WAVE2_TARGETS = (
        "fuzz_collar_rules",
        "fuzz_html_css",
        "fuzz_vt_escape",
        "fuzz_dns_wire",
    )

    def test_wave2_fuzz_targets_and_seeds_registered(self):
        cargo_toml = read_text("fuzz/Cargo.toml")
        assurance = read_text(".github/workflows/assurance.yml")

        for target in self.WAVE2_TARGETS:
            target_file = REPO_ROOT / "fuzz" / "fuzz_targets" / f"{target}.rs"
            self.assertTrue(target_file.is_file(), f"missing fuzz target: {target_file}")
            self.assertIn(f'name = "{target}"', cargo_toml)
            self.assertIn(f"--bin {target}", assurance)
            self.assertIn(target, assurance)

            seed_dir = REPO_ROOT / "fuzz" / "seeds" / target
            self.assertTrue(seed_dir.is_dir(), f"missing seed dir: {seed_dir}")
            seeds = [p for p in seed_dir.iterdir() if p.is_file() and p.stat().st_size > 0]
            self.assertGreaterEqual(len(seeds), 1, f"seed dir empty: {seed_dir}")

    def test_assurance_triggers_cover_wave2_crates(self):
        assurance = read_text(".github/workflows/assurance.yml")
        for crate_glob in (
            "crates/sex-collar/**",
            "crates/sex-html/**",
            "crates/sex-vt/**",
            "crates/sex-net/**",
        ):
            self.assertIn(crate_glob, assurance)

    def test_ledger_exists(self):
        ledger = REPO_ROOT / "docs/handoff/ledger/2026-12-02-w2-l10-fuzz-resilience.md"
        self.assertTrue(ledger.is_file(), f"missing Wave 2 Lane 10 ledger: {ledger}")


if __name__ == "__main__":
    unittest.main()
