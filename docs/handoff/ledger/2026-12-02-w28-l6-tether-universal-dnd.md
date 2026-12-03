# Wave 28, Lane 6 — Tether Cross-Machine `SXCN` v1 Universal Clipboard & Drag-and-Drop Continuity

- **Date**: 2026-12-02
- **Branch**: `next-wave/w28-l6-tether-universal-dnd`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Scope**: `apps/tether/src/{continuity_dnd.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w28-l6-tether-universal-dnd.md`
- **Status**: COMPLETE

---

## Summary of Changes

1. **`apps/tether/src/continuity_dnd.rs`** (`#![no_std]` + `alloc`, zero-panic):
   - **`SXCN` v1 Binary Wire Protocol (`encode_frame` / `decode_frame`)**:
     - Fixed 72-byte header with `"SXCN"` magic, version `1`, `MessageKind` (`PairChallenge`, `PairAccept`, `ClipboardOffer`, `ClipboardChunk`, `DragEnter`, `DragMove`, `DragDrop`, `DragCancel`, `Ack`, `Reject`), validated `SxcnFlags`, `session_id`, `peer_id`, monotonic `seq`, `payload_len`, zero-reserved check, and constant-time SHA-256 payload digest verification.
     - `SXP9` stream encapsulation (`encode_sxp_continuity` / `decode_sxp_continuity`) over canonical `STREAM_CONTINUITY = 5`.
   - **Collar Trust Pairing & Explicit Consent (`TrustedPeerRegistry`, `compute_collar_proof`)**:
     - Mutual `PairChallenge` / `PairAccept` handshake with constant-time SHA-256 Collar proof verification.
     - Bounded peer registry requiring explicit per-peer consent (`grant_consent`) before accepting incoming clipboard offers or drag-and-drop handoffs; untrusted peers are rejected with `RejectCode::UntrustedPeer`.
     - Monotonic per-peer sequence tracking rejecting `seq == 0` and any duplicate/stale sequence (`ReplayDetected`).
   - **MIME Allowlist, Payload Size Caps & Bounded Chunk Reassembly (`MimeAllowlist`, `ContinuitySession`)**:
     - Configurable `MimeAllowlist` with safe SexOS defaults and strict control-character/length validation.
     - Configurable `max_payload_bytes`, `max_chunk_bytes`, `max_inflight_transfers`, and `max_reassembly_memory_bytes` caps with memory reservation accounting and end-to-end SHA-256 verification on reassembly.
   - **Cross-Machine Drag-and-Drop & `X9FabricSession` Integration**:
     - Full `DragEnter` -> `DragMove` -> `DragDrop` / `DragCancel` state machine supporting both inline and chunked drag payloads across `ScreenEdge::{Left, Right, Top, Bottom}`.
     - `ContinuitySession::from_fabric_session` enforces `SessionState::Established` and inherits `X9FabricSession::session_id()`.
2. **`apps/tether/src/main.rs`**:
   - Wired `pub mod continuity_dnd;`.

---

## Verification

- **Host unit & integration tests**:
  `rustc --edition=2021 --test apps/tether/src/continuity_dnd.rs`
  - **50 passed, 0 failed, 0 warnings** (9 new `continuity_dnd` tests covering all 10 `SXCN` v1 message round-trips + `SXP9` encapsulation & malformed frame rejection, Collar untrusted-peer rejection / pairing proof / explicit consent, chunked clipboard transfer & reassembly, oversized payload & disallowed MIME rejection, sequence replay protection, end-to-end inline & chunked cross-machine drag-and-drop + cancel handoff, bounded reassembly memory cap + tampered chunk digest rejection, and `X9FabricSession` binding; plus 41 included `fabric_session` subsystem tests).
- **SexOS target check**:
  `cargo check --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -p tether`
  - **PASS** (0 errors, 0 warnings in `tether`).
