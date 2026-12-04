# Wave 36 Lane 1 — Live `SexNet` -> Kaleidoscope HTTP/2 & HTTP/3 Transport Bridge

- **Date:** 2026-12-03
- **Lane:** W36-L1
- **Branch:** `next-wave/w36-l1-sexnet-kaleidoscope-transport`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`
- **Scope:** `servers/sexnet/src/kaleidoscope_transport.rs`, `servers/sexnet/src/net_pipeline.rs`, `docs/handoff/ledger/2026-12-03-w36-l1-sexnet-kaleidoscope-transport.md`

## Summary

Implemented the **`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-external-dep, integer-only (`+soft-float` safe)** live `SexNet` -> Kaleidoscope HTTP/2 & HTTP/3 transport bridge in `servers/sexnet/src/kaleidoscope_transport.rs` and mounted `pub mod kaleidoscope_transport;` in `servers/sexnet/src/net_pipeline.rs` (leaving `servers/sexnet/src/main.rs` untouched to preserve SHA-256 self-wait pins):

1. **Core Exported Types:** `KaleidoscopeNetBridge`, `OriginPool`, `PooledConnection`, `SocketStream`, `DnsResolution`, `DnsCache`, `TransportQoSClass`, `CollarEgressPolicy`, `TlsAlpnState`, `AlpnProtocol`, `BridgeQoSScheduler`, `BridgeStats`, and `TransportError`.
2. **DoH/DoQ DNS Caching (`DnsCache` / `DnsResolution`):** Case-insensitive host lookup supporting positive TTL caching, negative (NXDOMAIN/NODATA) caching, remaining-TTL computation, on-demand expiration, and bounded oldest-entry eviction.
3. **Collar Egress Allowlist & SSRF Protection (`CollarEgressPolicy`):** Blocks loopback (`127.0.0.0/8`, `::1`), RFC 1918 private ranges (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `fc00::/7`), link-local (`169.254.0.0/16`, `fe80::/10`), CGNAT (`100.64.0.0/10`), IPv4-mapped IPv6 bypasses (`::ffff:127.0.0.1`), and cloud metadata endpoints (`169.254.169.254`, `100.100.100.200`, `fd00:ec2::254`) for untrusted web origins, while supporting explicit Collar private-egress allowlists and keeping cloud metadata blocked even for allowlisted origins.
4. **Per-Origin H2/H3 Connection Pooling, Coalescing & TLS 1.3 ALPN (`OriginPool` / `PooledConnection` / `TlsAlpnState`):** Multiplexes streams over H3/H2 connections (preferring H3 over H2), enforces `max_conns_per_origin` and `max_streams_per_conn` caps, supports SAN-authorized cross-origin H2/H3 connection coalescing, tracks TLS 1.3 ALPN negotiation state (`Pending` / `HandshakeInFlight` / `Negotiated` / `Failed`), and evicts idle or GOAWAY connections.
5. **QoS Priority & CoDel/DRR Scheduling (`TransportQoSClass` / `BridgeQoSScheduler`):** Enforces strict priority for `InteractiveDocument` ahead of weighted DRR scheduling across `Subresource` > `Media4K60` > `BackgroundFetch`, plus integer CoDel sojourn-time drops on stale `BackgroundFetch` frames.
6. **Bounded Send/Recv Flow-Control Windows & Clean Stream Teardown (`SocketStream`):** Enforces per-stream and connection-level send windows (surfacing `TransportError::FlowControlBackpressure` at 0 and recovering via `grant_send_window`), enforces bounded receive windows with replenishment on read, and cleanly detaches closed/reset streams from pooled connections.

## Verification

- `rustc --edition=2021 --test -D warnings servers/sexnet/src/kaleidoscope_transport.rs -o /tmp/w36_l1_test && /tmp/w36_l1_test`: **0 warnings, 9/9 passed**.
- `rustc --edition=2021 --test -D warnings servers/sexnet/src/net_pipeline.rs -o /tmp/w36_l1_net_pipeline_test && /tmp/w36_l1_net_pipeline_test`: **0 warnings, 30/30 passed** (9 `kaleidoscope_transport` tests + 21 existing `net_pipeline` / `doh_doq` / `qos_shaper` / `wireguard_fast` tests).
- `python3 -m unittest scripts/tests/test_self_wait_source.py`: **16/16 passed** (zero SHA-256 pin regressions; `servers/sexnet/src/main.rs` untouched).

## Files Touched

- `servers/sexnet/src/kaleidoscope_transport.rs` (created)
- `servers/sexnet/src/net_pipeline.rs` (mounted `pub mod kaleidoscope_transport;`)
- `docs/handoff/ledger/2026-12-03-w36-l1-sexnet-kaleidoscope-transport.md` (created)
