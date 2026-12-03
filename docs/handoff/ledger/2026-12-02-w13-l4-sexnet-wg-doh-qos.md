# W13-L4 Handoff Ledger — SexNet WireGuard Fast-Path, DoH/DoQ & Interactive-First QoS Shaper

- **Date:** 2026-12-02
- **Agent:** W13-L4 (SexNet WireGuard Fast-Path, DoH/DoQ & QoS Shaper Engineer)
- **Branch:** `next-wave/w13-l4-sexnet-wg-doh-qos`
- **Worktree:** `.worktrees/next-wave/l4-storage-net-speed`
- **Guardrail Status:** `servers/sexnet/src/main.rs` untouched (SHA-256 pin intact); all new modules mounted from unpinned `servers/sexnet/src/web.rs`.

## Delivered Modules (`no_std` + `alloc`, integer-only)

1. **`servers/sexnet/src/wireguard_fast.rs`**
   - `WgPeerTable` with IPv4 (`/0..=/32`) and IPv6 (`/0..=/128`) `AllowedIp` longest-prefix-match (LPM) cryptokey routing, reverse-path source IP verification (`verify_inbound_src`), and endpoint roaming updates.
   - `ReplayWindow`: RFC 6479 256-bit (`[u64; 4]`) sliding replay-window anti-replay filter covering in-order, out-of-order across 64-bit word boundaries, duplicate detection, `>= 256` window jumps, and `REJECT_AFTER_MESSAGES` counter exhaustion.
   - `SessionKeyState`: WireGuard `current` / `previous` / `next` session keypair rotation with responder `next -> current` confirmation promotion and volatile key zeroization on expiry/removal.
   - `PeerTimers`: passive (`KEEPALIVE_TIMEOUT_MS = 10s`) and persistent keepalive, rekey (`REKEY_AFTER_TIME_MS = 120s`, `REKEY_TIMEOUT_MS = 5s`), and key expiry (`REJECT_AFTER_TIME_MS = 180s`).
   - `TransportHeader`: Type-4 transport data header (`[4, 0, 0, 0] || receiver_index_le32 || counter_le64`) and packet encoder/decoder.

2. **`servers/sexnet/src/doh_doq.rs`**
   - Strict unpadded RFC 4648 Section 5 base64url encoder/decoder (rejects `=` padding and non-canonical trailing bits).
   - RFC 8484 DNS-over-HTTPS (`encode_doh_get` `?dns=`, `encode_doh_post` `application/dns-message`, `decode_doh_request`, `encode_doh_response`, `decode_doh_response` with `Content-Length`, `Transfer-Encoding: chunked`, and `Cache-Control: max-age=` extraction).
   - RFC 9250 DNS-over-QUIC 2-byte big-endian length-prefixed stream framing (`encode_doq_message`, `decode_doq_message`, incremental `DoqStreamParser`) enforcing mandatory `msg_id == 0`, plus `zero_dns_message_id` / `restore_dns_message_id`.
   - `UpstreamResolverState`: multi-upstream DoQ/DoH health state machine (`Healthy` / `Degraded` / `CircuitOpen`), integer EWMA RTT, bounded exponential backoff, and ranked `failover_order`.

3. **`servers/sexnet/src/qos_shaper.rs`**
   - `QosClassifier`: DSCP / protocol / port / X9 (`SXP9`) classifier into `Realtime`, `Interactive`, `Bulk`, and `Background`, with custom port overrides and small TCP control/ACK promotion.
   - `TokenBucket`: integer-only microsecond-precision rate limiter with `u128` fractional remainder accumulator.
   - `CoDelState`: RFC 8289 Controlled Delay AQM sojourn-time dropper using exact integer `isqrt_u32` control law.
   - `QosShaper`: interactive-first scheduler (`Realtime` -> `Interactive` ahead of `Bulk` / `Background` with anti-starvation burst guard), Deficit Round Robin (DRR) weighted fair sharing between `Bulk` and `Background`, per-queue CoDel AQM, and global egress `TokenBucket` pacing.

4. **Module Wiring**
   - Mounted `pub mod wireguard_fast;`, `pub mod doh_doq;`, and `pub mod qos_shaper;` via `#[path = "..."]` in `servers/sexnet/src/web.rs`.

## Verification

| Check | Result |
| --- | --- |
| `rustc --edition=2021 --test servers/sexnet/src/wireguard_fast.rs` | **7/7 PASS** |
| `rustc --edition=2021 --test servers/sexnet/src/doh_doq.rs` | **5/5 PASS** |
| `rustc --edition=2021 --test servers/sexnet/src/qos_shaper.rs` | **5/5 PASS** |
| `cargo check -p sexnet --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec` | **PASS** (0 new warnings) |
| `python3 scripts/tests/test_self_wait_source.py` | **16/16 PASS** |
