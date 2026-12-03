# Wave 2, Lane 10 — Deep Parser Fuzzing & Service Crash-Recovery Matrix

- **Date**: 2026-12-02
- **Branch**: `next-wave/w2-l10-fuzz-resilience`
- **Worktree**: `.worktrees/next-wave/l10-fuzz-ota-hygiene`
- **Exclusive Write Scope**: `fuzz/`, `scripts/tests/test_service_recovery_matrix.py`, `.github/workflows/assurance.yml`, `docs/handoff/ledger/2026-12-02-w2-l10-fuzz-resilience.md`

## Summary of Changes

### 1. Expanded Parser Fuzzing (`fuzz/` + `.github/workflows/assurance.yml`)
- Added and deepened 4 `cargo-fuzz` targets covering Wave 1/2 critical parser surfaces:
  - `fuzz_collar_rules` (`crates/sex-collar`): atomic rules file parsing, deny-overrides-permit and expiry boundary invariants, target token validation, `Right` wire-code decoding, and `DiaryRecord` decode/encode round-trip line-injection safety.
  - `fuzz_html_css` (`crates/sex-html`): deepened existing target to cover HTML5 DOM parsing, NUL-delimited external CSS sheets, `styles_at` animation/transition timelines, `@font-face` extraction, bounded `layout::render` pass, and URL resolution.
  - `fuzz_vt_escape` (`crates/sex-vt`): chunked terminal byte feeding across ANSI/CSI/SGR, OSC (title/hyperlinks/shell marks), Kitty APC graphics, and Sixel DCS, plus scrollback, selection modes, resize, and cursor-bounds assertions.
  - `fuzz_dns_wire` (`crates/sex-net`): DNS label/name encoding, A/AAAA query construction, strict DNS wire response parsing (compression pointers, CNAME chains, SOA/NS/A/AAAA RDATA), and chunked DoT (RFC 7858) / DoH (RFC 8484) `dns_secure::Lookup` framing.
- Added seed corpora under `fuzz/seeds/{fuzz_collar_rules,fuzz_html_css,fuzz_vt_escape,fuzz_dns_wire}/`.
- Registered `sex-collar`, `sex-vt` (`default-features = false`), and `sex-net` plus the new `[[bin]]` targets in `fuzz/Cargo.toml` and updated `fuzz/Cargo.lock`.
- Wired all 4 targets, their crate path triggers, and the service recovery matrix test into `.github/workflows/assurance.yml`.

### 2. Service Crash-Recovery & Watchdog Matrix (`scripts/tests/test_service_recovery_matrix.py`)
- Audited core organs without modifying `kernel/src/` or `servers/`:
  - `kernel/src/service_restart.rs`: bounded crash-loop cap (`MAX_RESTARTS = 8`, `CRASH_LOOP_TICKS = 60_000`), `GAVE_UP` teardown (`E_CLOSED`), driver/desk hang watchdogs (`hang_limit`, `desk_limit`, `desk_verdict`), pre-restart quiescence (`DOWN`, `purge_handoff_for_pd`, `program_workers::end`, `E_RESTARTED`, `pci_command::quiesce`, `iommu::revoke`, FLR `reset_begin`/`reset_end`, `PEER_RESTARTED`, inbox clear, Shell→Display cascade, desktop stop guard).
  - `servers/silk-shell/src/app_lifecycle.rs`: `OP_APP_REBORN` + `ack`, `OP_APP_EXIT`, restart-aware boot init (`restarts() > 0`), autofill/clipboard/input retirement, and forced close timeout.
  - `servers/sexdisplay/src/surface_lifecycle.rs`: 4-phase tombstone (`Live`/`Prepared`/`Committed`/`Acknowledged`), selection/surface wipe on `prepare`, `admit` liveness guard, and `reborn` precondition.
  - `servers/sexfiles/src/{fs_service.rs,trampoline.rs}`: `app_custody.reborn`/`OP_APP_EXIT` retirement across all per-app tables, post-restart `forget_stats(None)`, `revoke_under`, and uncommitted-change fail-closed guard.
  - `servers/sexnet/src/main.rs`: `app_custody.reborn`/`OP_APP_EXIT` retirement of `outbound`, `web`, `dns`, `seed`, `clock`, `trust`, and `source_denials` before cleanup ACK, plus `restricted::denied` gate.
  - `servers/collar/src/{main.rs,service.rs,protocol.rs}`: verified zero panicking `.unwrap()`/`.expect()` in untrusted IPC/service production code, fail-closed `DiaryFailure` and `UnauthorizedApprover` enforcement, atomic `reload_rules`, and `OP_APP_EXIT` → `revoke_pd` / `revoke_run` / `sweep_expired`.

## Verification
- `cargo check --locked --bin fuzz_collar_rules --bin fuzz_html_css --bin fuzz_vt_escape --bin fuzz_dns_wire` inside `fuzz/`
- `ruby -ryaml -e "YAML.load_file('.github/workflows/assurance.yml')"`
- `python3 -m unittest scripts/tests/test_service_recovery_matrix.py scripts/tests/test_x17_tether_proof.py`
