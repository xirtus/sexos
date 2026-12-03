# Wave 6, Lane 5 — NVMe SMART Thermal Health & Collar Lock-Revocation

- **Date**: 2026-12-02
- **Branch**: `next-wave/w6-l5-smart-collar` (from `f2fd36084`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `apps/sexdrive/`, `servers/collar/`, `docs/handoff/ledger/2026-12-02-w6-l5-smart-collar.md`

## Deliverables

1. **NVMe SMART / Thermal Health Analyzer (`apps/sexdrive/src/health.rs`, mounted in `apps/sexdrive/src/main.rs`)**:
   - `#![no_std]`-compatible, zero-heap NVMe SMART / Health Information Log Page (`LID 0x02`, 512 bytes) parser and health classifier (`SmartHealth::parse_log_page(&[u8; 512])`, plus `SmartHealth::parse_slice(&[u8])`).
   - Decodes:
     - Critical warning bitmask (spare below threshold, temperature limit, reliability degraded, media read-only, volatile backup failed, PMR read-only).
     - Composite temperature (Kelvin to Celsius via `kelvin - 273`) with thermal warning `>= 70 °C` and critical `>= 80 °C`, plus optional temperature sensors 1..=8.
     - Available spare % vs spare threshold, percentage used (wear level, warning `>= 80 %`, critical `>= 100 %`), endurance critical warning summary.
     - 128-bit little-endian counters saturated safely to `u64`: data units read/written, power-on hours, unsafe shutdowns, media and data integrity errors, error log entries, plus warning/critical composite temperature time (minutes).
   - Emits `HealthStatus::{Healthy, ThermalWarning, WearWarning, Critical}` with `as_str()` and `needs_attention()` helpers.
   - 7 host unit tests covering healthy parsing, thermal warning/critical boundaries (69/70/79/80 °C), wear warning/critical boundaries (79/80/99/100 %), spare threshold & media errors, all 6 critical-warning bits, 128-bit saturation & short slices, and zeroed unreported log pages.

2. **Collar Rate-Limited Grants, Time Windows & Session-Lock Auto-Revocation (`servers/collar/src/schedule.rs`, wired in `lib.rs`, `protocol.rs`, `service.rs`, `main.rs`)**:
   - `#![no_std]` `GrantGuard` enforcing:
     - **Per-PD sliding-window rate limit**: bounded per-PD timestamp history (`MAX_TRACKED_PDS = 64`, default 16 grants / 60s window, configurable via `set_rate_limit`), isolating PDs and recovering as entries age out.
     - **Optional time-of-day policy window (`TimeWindow { start_min, end_min }`)**: supports both daytime (`09:00..17:00`) and overnight wrap-around (`22:00..06:00`) windows, failing closed on out-of-range bounds.
     - **Session-lock auto-revocation (`CollarService::on_session_lock(now)`)**: immediately revokes all active elevated grants and pending Silk Shell consent cards, writes `Effect::Deny` diary audit entries with actor `"collar:session_lock"` for every revoked item, and blocks new grant issuance (`DenyReason::SessionLocked`) until `on_session_unlock(now)` is called.
   - Added `DenyReason::{RateLimited, OutsideTimeWindow, SessionLocked}` and Ring-3 PDX opcodes `OP_COLLAR_SESSION_LOCK` (`0xC7`) and `OP_COLLAR_SESSION_UNLOCK` (`0xC8`) gated to `SILK_SHELL_PD`.
   - 6 new host unit tests (3 in `schedule::tests`, 3 end-to-end in `service::tests`), bringing `servers/collar` to 18/18 passing tests.

## Verification

- `rustc --edition=2021 --test apps/sexdrive/src/health.rs` → **7/7 passed** (0 warnings)
- `cargo test --manifest-path servers/collar/Cargo.toml` → **18/18 passed** (0 warnings)
- `cargo check --manifest-path apps/sexdrive/Cargo.toml --target x86_64-sex.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem` → **passed** (0 warnings in `health.rs`)
- `cargo check --manifest-path servers/collar/Cargo.toml --features ring3 --target x86_64-sex.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem` → **passed** (0 warnings)
