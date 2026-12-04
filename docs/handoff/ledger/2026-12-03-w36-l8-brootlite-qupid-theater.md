# Wave 36 Lane 8 — Unified Brootlite <-> Qupid 4K60 Media Theater Handoff

- **Date**: 2026-12-03
- **Branch**: `next-wave/w36-l8-brootlite-qupid-theater`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Scope**:
  - `apps/brootlite/src/theater_handoff.rs`
  - `apps/brootlite/src/main.rs`
  - `docs/handoff/ledger/2026-12-03-w36-l8-brootlite-qupid-theater.md`

## Summary

Implemented the `#![no_std]` + `alloc` (`#![forbid(unsafe_code)]`) Unified Brootlite <-> Qupid 4K60 Media Theater Handoff module in `apps/brootlite/src/theater_handoff.rs` and wired `pub mod theater_handoff;` into `apps/brootlite/src/main.rs`:

- **Deterministic `SXTH` v1 Binary Handoff Wire Format (`TheaterLaunchPacket`, `SubtitleTrackRef`, `ChapterMarker`, `TheaterCapabilities`)**:
  - Encodes and decodes `SXTH` v1 packets with 4-byte magic (`SXTH`), version validation, strict header flag/reserved-byte validation, trailing-byte rejection, and IEEE CRC-32 integrity verification.
  - Carries stream source kind (`DirectUrl`, `SwarmHandle`, `LocalMedia`) and URL/handle, media ID, display title, `resume_pts_us`, `duration_us`, HDR10 / 4K60 / fullscreen / PiP / audio-passthrough flags, `AudioChannelLayout` (Mono through SpatialAtmos), `max_fps`, subtitle track list (`language`, `label`, `format`, `offset_ms`, `forced`, `uri`), and validated chapter markers (`start_pts_us <= end_pts_us`).
- **Collar Capability Token Enforcement (`CollarCapabilityToken`, `TheaterHandoffBridge`)**:
  - Mints and verifies 128-bit keyed MAC tokens binding `(token_id, scope_bits, expires_at_us, issuer, media_id, source)` with constant-time comparison.
  - Enforces issuer presence, expiration (`now_us <= expires_at_us`), and capability scopes (`COLLAR_CAP_THEATER_LAUNCH`, plus `COLLAR_CAP_SWARM_STREAM` for Swarm handles and `COLLAR_CAP_HDR10_OUT` when HDR10 is requested).
  - Automatically hydrates `resume_pts_us` from `ResumeBookmarkStore` during `prepare_handoff` when unset (`0`).
- **Playback Resume Bookmarks & "Continue Watching" Queue (`ResumeBookmark`, `ResumeBookmarkStore`)**:
  - Enforces exact progress thresholds: `< 5%` ignored (`BookmarkOutcome::IgnoredUnderThreshold`), `5%..95%` saved for resume (`BookmarkOutcome::SavedForResume`), and `>= 95%` marked watched/completed (`BookmarkOutcome::MarkedCompleted`) and excluded from Continue Watching.
  - Serves a deterministic "Continue Watching" queue ordered by `updated_at_us` descending with `media_id` ascending tie-breaking.

## Verification

- `rustc --edition=2021 --test -D warnings apps/brootlite/src/theater_handoff.rs -o /tmp/w36_l8_test && /tmp/w36_l8_test`: **9 passed, 0 failed, 0 ignored, 0 warnings**.
- `cargo check -p brootlite --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS, 0 warnings in `brootlite`**.

### Unit Tests (`theater_handoff::tests`)
1. `sxth_v1_encode_decode_roundtrip_is_deterministic`
2. `malformed_magic_version_and_truncated_packets_rejected`
3. `subtitle_tracks_and_chapter_markers_serialize_and_validate`
4. `collar_capability_token_enforces_signature_expiry_and_scope`
5. `resume_bookmark_thresholds_ignore_under_5_save_5_to_95_and_complete_at_95`
6. `continue_watching_queue_orders_most_recent_first_and_excludes_completed`
7. `bridge_hydrates_resume_pts_from_bookmark_store_when_zero`
8. `direct_url_sdr_stereo_handoff_requires_only_theater_launch_scope`
9. `unknown_header_flags_and_trailing_bytes_rejected`
