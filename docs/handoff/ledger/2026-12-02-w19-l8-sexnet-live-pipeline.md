# W19-L8: SexNet Unified Packet & DNS Pipeline Wiring

- **Lane / Branch**: `W19-L8` / `next-wave/w19-l8-sexnet-live-pipeline`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Guardrail**: `servers/sexnet/src/main.rs` untouched (SHA-256 pinned); wired via unpinned `servers/sexnet/src/web.rs`.

## Changes
1. **`servers/sexnet/src/net_pipeline.rs`** (`#![no_std]` + `alloc`, integer-only):
   - Implemented `SexNetPipeline` unifying:
     - **Egress**: `QosClassifier` -> `QosShaper` (strict-priority `Realtime`/`Interactive`, DRR + CoDel for `Bulk`/`Background`) -> optional `WgPeerTable` AllowedIPs Type-4 transport encapsulation (`EgressFrame::WireGuardTunnel` vs `EgressFrame::Direct`), preserving destination IP across DRR reordering and CoDel drops via an inline envelope.
     - **Ingress**: WireGuard Type-4 header decode -> peer lookup -> `ReplayWindow` anti-replay validation -> reverse-path AllowedIPs source check -> inner packet classification (`IngressDispatch`).
     - **DNS**: `UpstreamResolverState` failover framing over RFC 8484 DoH (`POST`/`GET`) and RFC 9250 DoQ (mandatory `msg_id == 0` with response ID restoration), circuit-breaker health tracking, and `resolve_dns_with_failover`.
     - **Telemetry**: `NetPipelineStats` (`egress_shaped`, `egress_tail_drops`, `wg_encapped`, `wg_direct_bypass`, `wg_ingress_accepted`, `wg_replays_dropped`, `wg_ingress_errors`, `doh_doq_queries`, `doh_doq_failovers`, `codel_drops`).
   - Added 4 end-to-end integration tests covering interactive-over-bulk QoS + WireGuard AllowedIPs encap, WireGuard duplicate/too-old replay rejection & spoofed-src rejection, DoQ->DoH failover + circuit breaker + DoQ ID restoration, and CoDel drop + pipeline stats accounting.
2. **`servers/sexnet/src/web.rs`**:
   - Wired `pub mod net_pipeline;` alongside `wireguard_fast`, `doh_doq`, and `qos_shaper`.
3. **`servers/sexnet/src/qos_shaper.rs`**:
   - Fixed DRR deficit stall in `try_dequeue_drr_lower` when a packet's wire length does not evenly divide the class quantum (adds one round's quantum before rotating when `0 < deficit < head_len`).

## Verification
- **Host unit & integration tests**: `rustc --edition=2021 --test servers/sexnet/src/net_pipeline.rs` -> **21/21 PASS** (4 new `net_pipeline` e2e tests + 17 `wireguard_fast`/`doh_doq`/`qos_shaper` tests).
- **Bare-metal target check**: `cargo check -p sexnet --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec` -> **PASS, 0 warnings** in `net_pipeline.rs` and `qos_shaper.rs`.
- **Self-wait source gate**: `python3 scripts/tests/test_self_wait_source.py` -> **16/16 PASS**.
