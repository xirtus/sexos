# Wave 20, Lane 2 — W3C Fetch, ReadableStream, AbortController & WebSocket Client Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w20-l2-web-fetch-streams-ws` (base: `05934b602`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Exclusive Scope**: `crates/sex-web/src/fetch_streams.rs`, `crates/sex-web/src/websocket_client.rs`, `crates/sex-web/src/lib.rs`, `docs/handoff/ledger/2026-12-02-w20-l2-web-fetch-streams-ws.md`

## Implemented Changes

### 1. W3C Fetch API, AbortController & WHATWG Streams (`crates/sex-web/src/fetch_streams.rs`)
- **W3C Fetch Core (`#![no_std]` + `alloc`)**:
  - Case-insensitive [`Headers`] map with RFC 9110 name/value validation and [`HeaderGuard`] (`None`, `Request`, `RequestNoCors`, `Response`, `Immutable`) enforcing forbidden request headers (`Host`, `Origin`, `Cookie`, `Sec-*`, `Proxy-*`, etc.), forbidden response headers (`Set-Cookie`, `Set-Cookie2`), and CORS-safelisted header checks.
  - [`FetchRequest`] & [`FetchResponse`] with [`CorsMode::{Cors, NoCors, SameOrigin}`], [`RedirectMode::{Follow, Error, Manual}`], [`CredentialsMode::{Omit, SameOrigin, Include}`], preflight `OPTIONS` request builder (`requires_preflight`, `build_preflight_request`), CORS response validation (rejecting wildcard `*` with `credentials=include`), and redirect evaluation (`303`/`301`/`302` method rewriting, redirect limits, opaque-redirect).
- **Cancellation (`AbortController` / `AbortSignal`)**:
  - Idempotent `abort(reason)` propagation, dynamic listener add/remove fanout, `AbortSignal::already_aborted`, and `AbortSignal::any` composite cancellation.
- **WHATWG Streams (`StreamQueue`, `ReadableStream`, `WritableStream`)**:
  - Bounded high-water-mark byte backpressure queue (`desired_size`, `is_backpressured`, `StreamError::BackpressureFull`).
  - `ReadableStream::tee()` dual-branch splitter (preserving buffered chunks and fanning out live [`ReadableStreamController`] writes atomically across branches).
  - `ReadableStream::pipe_through` chunk transform and `pipe_to` with `AbortSignal` cancellation propagation into [`WritableStream`].

### 2. RFC 6455 WebSocket Client Protocol Engine (`crates/sex-web/src/websocket_client.rs`)
- **Handshake Verifier (`#![no_std]` + `alloc`)**:
  - Pure `#![no_std]` FIPS 180-4 SHA-1 (`sha1_digest`) and RFC 4648 Base64 (`base64_encode`) powering `compute_sec_websocket_accept` / `verify_sec_websocket_accept` (constant-time compare) and `WsClient::accept_handshake` (`101`, `Upgrade: websocket`, `Connection: Upgrade`, `Sec-WebSocket-Accept`).
- **Frame Codec & Client State Machine (`WsFrame`, `WsClient`, `WsOpcode`, `WsState`)**:
  - Mandatory client-to-server 4-byte XOR masking (`apply_xor_mask`, SplitMix64 mask key generator), rejection of masked server frames, non-zero RSV bits, reserved opcodes, non-canonical extended payload lengths, and fragmented or oversized (`> 125` bytes) control frames.
  - Fragmented `Text`/`Binary` message reassembly across arbitrary byte boundaries with UTF-8 validation on `Text` frames.
  - Interleaved control-frame handling during fragmented messages (auto-queuing masked `Pong` replies on `Ping`).
  - Full close-code state machine (`Connecting` -> `Open` -> `Closing` -> `Closed`) enforcing RFC 6455 §7.4 wire close codes and close echo replies.

### 3. Crate Exports (`crates/sex-web/src/lib.rs`)
- Exported `pub mod fetch_streams;` and `pub mod websocket_client;` and re-exported their public API types and helpers.

## Verification

| Check | Result |
| --- | --- |
| `cargo test --locked -p sex-web` | **PASS** (142 unit tests incl. 8 new `fetch_streams` + `websocket_client` tests + 29 integration tests = 171 passed, 0 failed, 0 new warnings) |
