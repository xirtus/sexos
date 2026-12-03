# Wave 34 Lane 2 — X9 Tab Teleportation & Remote WebGPU Offload (`SXTP` v1 over `SXP9`)

- **Date**: 2026-12-03
- **Branch**: `next-wave/w34-l2-x9-tab-teleport`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Scope**: `apps/kaleidoscope/src/x9_tab_teleport.rs`, `docs/handoff/ledger/2026-12-03-w34-l2-x9-tab-teleport.md`

## Summary

Implemented `apps/kaleidoscope/src/x9_tab_teleport.rs` (1,924 lines, pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero external crate dependencies, left unwired from `lib.rs`/`main.rs` for zero-conflict integration):

1. **Deterministic `SXTP` v1 Wire Protocol (`SXTP_MAGIC = *b"SXTP"`, `TeleportPacket`, `encode_teleport_packet`, `decode_teleport_packet`)**:
   - Fixed 58-byte big-endian header + length-prefixed UTF-8/binary body + 32-byte FIPS 180-4 SHA-256 integrity trailer (verified in constant time before parsing body fields).
   - Carries `tab_id`, `origin`, `current_url`, SPA `history_stack` + bounds-checked `history_index`, sanitized `(scroll_x, scroll_y)`, `form_draft_snapshot`, `cookies`, `media_pts_us` + `media_playing` for seamless YouTube/video playback resume, `webgpu_offload_mode` (`Local` | `RemoteGpuStream240Hz`) + `RemoteGpuStreamConfig`, monotonic `sequence_no`, and optional encrypted sensitive-session blob.
   - Enforces `MAX_TELEPORT_BYTES` (256 KiB), item count caps, zero-sequence rejection, unknown-flag rejection, and trailing-byte rejection.
2. **Collar-Gated Teleport Coordinator (`TabTeleportCoordinator`, `TrustedPeerNode`, `TeleportState`)**:
   - Manages X9 peer trust via `graft_peer` / `prune_peer` and enforces explicit Collar `collar_trusted` + `consent_granted` checks before exporting or importing tab state.
   - Never teleports `HttpOnly` cookies or `Password` form credentials in plaintext; strips them by default and fails closed (`TeleportError::UnattestedPeerForSensitiveSession`) if `include_encrypted_session == true` is requested for an unattested peer. On mutually attested peers, encrypts the sensitive bundle with a domain-separated SHA-256-CTR stream cipher keyed from peer attestation material and `(tab_id, sequence_no)`.
   - Per-peer monotonic `sequence_no` tracking rejects duplicate and stale replay packets (`TeleportError::ReplayDetected`).
3. **Remote WebGPU / Three.js Offload Session (`RemoteGpuOffloadSession`)**:
   - Negotiates refresh rate tiers (`60` / `120` / `240` Hz, downgraded to peer capability cap), resolution bounds, and bandwidth cap.
   - Tracks remote frame presentation count, EWMA and peak frame latency, and peer heartbeat timestamps; automatically performs graceful fallback to `WebGpuOffloadMode::Local` when heartbeat silence exceeds `REMOTE_GPU_HEARTBEAT_TIMEOUT_MS` (`500 ms`) or when the hosting peer is pruned.

## Verification

- `rustc --edition=2021 --test -D warnings apps/kaleidoscope/src/x9_tab_teleport.rs -o /tmp/w34_l2_test && /tmp/w34_l2_test`: **14 passed, 0 failed, 0 ignored** (0 warnings).
  - Covers FIPS 180-4 SHA-256 `"abc"` vector, `SXTP` v1 round-trip, corrupted SHA-256 digest rejection, bad magic & version rejection, untrusted/unconsented Collar refusal, `HttpOnly` cookie & `Password` non-leakage on unattested peers, mutually attested encrypted session restoration, seamless YouTube `media_pts_us` + scroll + SPA history restoration, 240 Hz Remote WebGPU offload negotiation & `> 500 ms` heartbeat-timeout local fallback, refresh-rate downgrade & invalid-tier rejection, replay protection, `MAX_TELEPORT_BYTES` enforcement, `prune_peer` local fallback, and import-triggered offload activation.
- `#![no_std]` submodule compile check (`rustc --edition=2021 --crate-type=lib -D warnings` with `#![no_std]` + `extern crate alloc;`): **PASS, 0 warnings**.
