# Lane 5 Ledger — Collar Rights Service, SexBell Audio Polish & Sext Pager V1

- **Branch**: `next-wave/l5-collar-bell-sext` (base `origin/master` @ `236e25a3a`)
- **Date**: 2026-12-02
- **Scope**: `servers/collar/` (new), `crates/sex-collar/`, `servers/sexbell/`, `servers/sext/`

## 1. Collar Ring-3 Rights Service (`servers/collar/`, `crates/sex-collar/`)

### Implemented
- **`crates/sex-collar/src/lib.rs`**:
  - Added `DIARY_PATH = "/system/collar/diary"`, `Right::ALL`, `Right::to_u8` / `Right::from_u8` (stable non-zero wire codes `1..=10`), `Right::label` (using canonical SexOS terms: `graft`, `prune`, `hotswap`, `Reboot`), public `Effect::as_str`, and `is_valid_target` (rejects wildcards, control bytes, whitespace, non-ASCII).
- **`servers/collar/`** (standalone `#![no_std]` + `alloc` library + `ring3`-gated binary):
  - `src/protocol.rs`: PDX opcodes (`OP_COLLAR_REQUEST = 0xC0` .. `OP_COLLAR_DIARY_COUNT = 0xC6`), `ConsentCard`, `ConsentDecision`, `ConsentStatus`, `DenyReason`, and 64-bit packed PDX reply codec (`encode_reply` / `decode_reply`).
  - `src/service.rs`: `CollarService<D: DiarySink>` pure state machine:
    - Atomically parses `/system/collar/rules` via `sex_collar::parse_rules` (malformed reloads preserve existing rules).
    - Issues single-task expiring `Grant`s for `graft`, `power`, `network`, `disks`, `devices`, `tether` (and all other `Right` variants), strictly bound to `(caller_pd, right, target, run, expires_at)`.
    - Explicit `deny` rules override `permit` rules regardless of order, block consent prompts, and immediately override previously issued grants on reload.
    - Silk Shell consent-card queue (`SILK_SHELL_PD = 3`): only Silk Shell may poll or approve/deny pending cards; unauthorized PDs receive `UnauthorizedApprover` and are logged as `Deny`.
    - Append-only `DiaryRecord` audit logging with fail-closed behavior (a diary write error prevents grant issuance).
    - `revoke_run` and `revoke_pd` (`OP_APP_EXIT`) clean up both active grants and pending consent cards.
  - `src/main.rs`: Ring-3 PDX event loop (`#[cfg(feature = "ring3")]`, `x86_64-sex` target verified).

### Integration Follow-ups (outside Lane 5 write scope)
- Add `"servers/collar"` to root `Cargo.toml` `workspace.members` (and remove the standalone `[workspace]` table in `servers/collar/Cargo.toml`) plus a `build_collar` entry in `sexos_build_spec.toml` when spawning Collar at BOOT.
- Wire Silk Shell's consent card UI (`servers/silk-shell/`) to poll `OP_COLLAR_CONSENT_POLL` and submit `OP_COLLAR_CONSENT_DECIDE`.

## 2. SexBell Real-Time Audio Polish (`servers/sexbell/`)

### Audit Findings & Fixes
1. **8 KiB stack copy per period in `sound.rs::Player::pump()`**: Replaced `let mut period = self.period;` + stack `[0; PERIOD_BYTES]` with direct `&self.period` / `&SILENCE_PERIOD` static submission.
2. **Hard digital clipping on multi-stream mixing**: Added `servers/sexbell/src/dsp.rs::soft_limit` and `pack_limited_s16le` — bit-exact pass-through below `±28672` (~-1.16 dBFS) with a smooth integer rational knee up to `±32767` (zero heap, zero float).
3. **Stream underrun click/crackle**: Added per-stream `last_sample` tracking and `dsp::fade_out_underrun` (64-frame / ~1.33 ms linear de-click ramp) when an active stream runs dry mid-period.
4. **Direct PCM FIFO (`OP_BELL_PCM`)**: Replaced `static mut PCM_RING` + manual modulo indices with lock-free SPSC `dsp::PcmRing<16_384>` using `Acquire`/`Release` atomics, bitmask indexing, and overrun/underrun counters.
5. **Failed `card.submit()` clock stall**: On transient `Err("usb_full" | "ring_full")`, `pump()` now credits already-taken frames in `self.took[slot]` back to `ring::PLAYED` instead of stranding client playback clocks and wiping queued notes.

## 3. Sext Demand Pager V1 Readiness (`servers/sext/`)

### Audit Against `STUB_SERVER_KILL_LIST_V1.md` & `crates/sex-pdx/src/paging.rs`
- `servers/sext` is already a workspace member (`Cargo.toml:23`) and `sexos_build_spec.toml` build target, and already implements capability-backed demand-zero paging (`allocator.rs`, `pager.rs`, `workspace.rs`, 29 host tests in `tests/sext_pager.rs`).
- **Kernel hook check (for Lane 1)**: `kernel/src/ipc/pagefault.rs` ALREADY forwards page faults over `sex_pdx::SLOT_SEXT` (slot 2) using nonzero `OP_FAULT_NOTICE = 0x103` with `[fault_addr, error_code, token]` passed by value. The old `opcode = 0` / kernel-stack-pointer landmine from `STUB_SERVER_KILL_LIST_V1.md` is already resolved on `origin/master`. Note that `0xF0` is `OP_SILKBAR_PING` in `crates/sex-pdx/src/lib.rs:166`, so `0x103` remains the canonical live kernel opcode.
- **Added `servers/sext/src/policy.rs`**: Pure `no_std` policy module with `classify_fault_opcode` (rejects `0`, classifies live `0x103` and legacy V1 `0xF0`), `RegionPolicy` (demand-zero + `LazyStack { guard_pages }` with explicit guard-page denial and present-page protection fault denial), and `FaultStormGuard` (per-PD consecutive same-page fault budget). Wired `classify_fault_opcode` into `servers/sext/src/main.rs`.

## 4. Verification

| Suite | Command | Result |
|---|---|---|
| `sex-collar` host tests | `cargo test -p sex-collar` | 5 passed, 0 failed |
| `collar` host tests | `cargo test --manifest-path servers/collar/Cargo.toml` | 9 passed, 0 failed |
| `sexbell` DSP host tests | `rustc --edition=2021 --test servers/sexbell/src/dsp.rs` | 4 passed, 0 failed |
| `sexbell` full sound host gate | `bash scripts/sound_host_gate.sh` | PASS (all 5 test binaries) |
| `sext` policy host tests | `rustc --edition=2021 --test servers/sext/src/policy.rs` | 4 passed, 0 failed |
| `sext` pager host gate | `bash scripts/sext_pager_host_gate.sh` | 29 passed, 0 failed |
| Ring-3 `collar` build | `cargo +nightly check -Z build-std=core,alloc --target x86_64-sex.json --manifest-path servers/collar/Cargo.toml --features ring3 --bin collar` | PASS (0 warnings) |
| Ring-3 `sexbell` & `sext` build | `cargo +nightly check -Z build-std=core,alloc --target x86_64-sex.json -p sexbell -p sext` | PASS |
