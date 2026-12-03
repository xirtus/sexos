# Wave 24, Lane 6 — SexHTTP Server-Sent Events, WebTransport & RFC 6265bis CookieJar

- **Branch**: `next-wave/w24-l6-http-sse-cookies`
- **Worktree**: `.worktrees/next-wave/l6-toolkit-spindle`
- **Exclusive write scope**: `crates/sex-http/src/sse_webtransport.rs`, `crates/sex-http/src/cookie_jar.rs`, `crates/sex-http/src/lib.rs`, `docs/handoff/ledger/2026-12-02-w24-l6-http-sse-cookies.md`
- **Status**: COMPLETE

---

## 1. W3C Server-Sent Events & HTTP/3 WebTransport (`crates/sex-http/src/sse_webtransport.rs`)

Pure `#![no_std]` + `alloc` sans-I/O implementation reusing `crate::h3::varint`:

- **W3C Server-Sent Events (`SseParser`, `SseEvent`)**:
  - Incremental UTF-8 streaming decoder handling arbitrary chunk boundaries, split multi-byte UTF-8 sequences, invalid UTF-8 replacement (`U+FFFD`), split `\r\n` pairs, and single leading UTF-8 BOM (`0xEF 0xBB 0xBF`) stripping.
  - Supports `event:`, multi-line `\n`-joined `data:` (including empty `data` dispatch), `id:` (`Last-Event-ID` persistence with `U+0000` rejection), ASCII-decimal `retry:` ms, `:` comment skipping, and `\r\n` / `\r` / `\n` line endings.
- **HTTP/3 WebTransport Framing (`WebTransportSession`, `WtDatagram`, `WtBiStream`, `WtUniStream`, `WtCloseCapsule`, `WtCapsule`)**:
  - Quarter-stream-ID (`session_id / 4`) HTTP/3 datagram framing with max-size and session-ID validation.
  - Bidirectional (`0x41`) and unidirectional (`0x54`) WebTransport stream header framing, concurrency credit limits, and per-stream + session-wide send/receive flow-control credits.
  - RFC 9297 capsule framing for `CLOSE_WEBTRANSPORT_SESSION` (`0x2843`), `DRAIN_WEBTRANSPORT_SESSION` (`0x78ae`), and forward-compatible unknown capsule skipping.

## 2. RFC 6265bis CookieJar (`crates/sex-http/src/cookie_jar.rs`)

Pure `#![no_std]` + `alloc` cookie storage, validation, and serialization engine:

- `Set-Cookie` parser & RFC 6265 §5.4-sorted `Cookie` header serializer supporting `Domain`, `Path`, `Max-Age`, `Expires` (built-in `#![no_std]` RFC 6265 §5.1.1 HTTP-date parser), `Secure`, `HttpOnly`, `SameSite::{Strict, Lax, None}`, and CHIPS `Partitioned`.
- Enforces `SameSite=None` requires `Secure`, `__Secure-` and `__Host-` prefix invariants, `HttpOnly` isolation from non-HTTP APIs, and `Secure` origin overwrite protection.
- Enforces CHIPS `Partitioned` third-party isolation keyed by top-level site.
- Enforces configurable per-origin and global LRU eviction caps with expiry purging and telemetry (`CookieJarStats`).

## 3. Exports & Verification

- Exported `pub mod cookie_jar;` and `pub mod sse_webtransport;` in `crates/sex-http/src/lib.rs`.
- `cargo check --locked -p sex-http`: **PASS** (0 new warnings; pure `#![no_std]` + `alloc`).
- `cargo test --locked -p sex-http`: **96 passed, 0 failed, 0 new warnings** (83 baseline + 13 new unit tests: 8 in `sse_webtransport`, 5 in `cookie_jar`).
