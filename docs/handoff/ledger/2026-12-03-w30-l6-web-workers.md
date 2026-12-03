# Wave 30 Lane 6 — Kaleidoscope Web Workers, SharedWorker, MessageChannel & BroadcastChannel

- **Date**: 2026-12-03
- **Branch**: `next-wave/w30-l6-web-workers`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Scope**: `crates/sex-web/src/web_workers.rs`, `crates/sex-web/src/lib.rs`, `docs/handoff/ledger/2026-12-03-w30-l6-web-workers.md`

## Summary

Implemented `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` Web Workers concurrency and messaging primitives in `crates/sex-web/src/web_workers.rs` and wired `pub mod web_workers;` with top-level re-exports in `crates/sex-web/src/lib.rs`:

1. **Transferable `ArrayBuffer` & Structured Message Envelope (`TransferableBuffer`, `MessagePayload`, `WorkerMessage`)**:
   - Zero-copy ownership transfer via `TransferableBuffer::transfer()` and `WorkerMessage::with_transfers(...)` using `core::mem::take` (preserving the backing heap allocation pointer without copying).
   - Marks transferred sender buffers as `detached = true` (`byte_length() == 0`), returning `Err(WorkerError::DetachedBuffer)` on subsequent reads, mutations, or re-transfers.
   - Atomic transfer-list validation: if any buffer in a transfer list is already detached or any port is closed, no buffers are detached.
2. **Dedicated `WebWorker` & `WorkerPool`**:
   - Enforces same-origin script URL resolution (`resolve_same_origin_script_url`) against `SiteOrigin`, rejecting cross-origin host/scheme/port script URLs with `WorkerError::SecurityError`.
   - Provides isolated worker IDs (`WorkerId`) and bidirectional mailboxes (`post_message`/`recv_message`, `worker_recv_message`/`worker_post_message`), `terminate()` (flushes both mailboxes and rejects future sends/receives with `WorkerError::Terminated`), `terminate_origin()`, `reap_terminated()`, and configurable per-origin concurrency caps (`MAX_WORKERS_PER_ORIGIN = 16`).
3. **`SharedWorkerRegistry`**:
   - Deduplicates shared worker instances by `(SiteOrigin, canonical_script_url, name)`, enforcing same-origin script URLs.
   - Hands out an entangled `MessagePort` per browsing context, supports multi-tab fan-in (`recv_any`), unicast reply (`reply_to_port`), and broadcast (`broadcast_to_ports`), and reference-counts active ports so the shared worker tears down cleanly when its last port closes or is dropped.
4. **`MessageChannel` & `MessagePort`**:
   - Entangled port pairs `(port1, port2)` with `start()`, `post_message()`, `recv()`, `close()`, and `Drop`-based cleanup.
   - Move-only `MessagePort` endpoints transfer across workers via `WorkerMessage::transferred_ports` while preserving peer entanglement (and resetting queue delivery until the receiver calls `start()`).
5. **`BroadcastHub` (`BroadcastChannel`)**:
   - Strictly origin-scoped and channel-name-scoped fan-out delivery.
   - Never echoes messages back to the sender's own handle and never leaks messages across different `SiteOrigin`s.

## Verification

- `cargo test -p sex-web --lib web_workers`: **12 passed, 0 failed** (0 warnings in `sex-web`)
- `cargo check -p sex-web`: **PASS** (0 warnings in `sex-web`)
