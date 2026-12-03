# W22-L6 Handoff Ledger: Formal SexNet WireGuard, DoH/DoQ & CoDel QoS Security Proofs

- **Date:** 2026-12-02
- **Lane:** W22-L6 (`next-wave/w22-l6-formal-sexnet-wg-qos`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Pinned Files Untouched:** `servers/sexnet/src/main.rs`, `servers/sexgpu-nv/`

## Summary of Changes

1. **`tests/formal_sexnet_security.rs`** (standalone host-runnable formal proof harness via `#[path = "../servers/sexnet/src/net_pipeline.rs"]`, 9 formal proofs + 21 embedded SexNet module tests = **30 tests**):
   - **RFC 6479 256-Bit `ReplayWindow` Equivalence Proofs (2 tests):**
     - `proof_rfc6479_replay_window_10000_step_oracle_equivalence`: 10,000-step deterministic SplitMix64 sequence (in-order, out-of-order across word boundaries `63/64/127/128/191/192/255`, active-window duplicates, ancient counters `< top - 255`, large jumps `>= 256`, and exhaustion probes `>= REJECT_AFTER_MESSAGES`) verified at every step against an exact `HashSet<u64>` + `max_seen` shadow oracle for both non-mutating `check()` and mutating `check_and_update()` — proves zero duplicate or expired counters are ever accepted.
     - `proof_rfc6479_replay_window_exhaustive_shift_and_exhaustion_boundaries`: exhaustively verifies every single bitmap shift `1..=260` across all 4 `u64` words plus the `REJECT_AFTER_MESSAGES` boundary.
   - **WireGuard `AllowedIPs` LPM Routing & Spoofing Proofs (2 tests):**
     - `proof_allowed_ips_lpm_500_v4_and_v6_probes_and_spoofing_rejection`: 500 randomized IPv4 probes (`/0`, `/8`, `/16`, `/24`, `/32`) + 500 randomized IPv6 probes (`/0`, `/8`, `/32`, `/64`, `/128`) verified 100% against an independent bit-by-bit brute-force LPM oracle, plus reverse-path `verify_inbound_src` spoofing rejection across all 8 peers.
     - `proof_inbound_spoofing_rejection_preserves_replay_window`: proves `SexNetPipeline::process_wg_ingress` rejects spoofed inner source IPs (`WgError::SourceIpNotAllowed`) without consuming the legitimate peer's replay window slot.
   - **Interactive-First `QosShaper` Starvation-Freedom & CoDel Proofs (2 tests):**
     - `proof_qos_interactive_first_latency_bound_and_starvation_freedom`: saturates `Bulk` and `Background` queues at 100% while injecting 20 `Realtime` + `Interactive` (SSH/X9) bursts; proves `Realtime`/`Interactive` always dequeue ahead of `Bulk`/`Background` with `< 1 ms` sojourn latency while `Bulk` and `Background` both make steady 2:1 DRR progress during quiet windows.
     - `proof_qos_anti_starvation_guard_and_codel_bufferbloat_control`: proves the `hi_prio_burst_limit` (32) anti-starvation guard prevents 100% bulk starvation under continuous `Realtime` flood, and verifies RFC 8289 CoDel drops persistently bloated `Bulk` packets (`codel_drops > 0`).
   - **DoH/DoQ Wire-Safety & Circuit-Breaker Failover Proofs (3 tests):**
     - `proof_doh_doq_100_random_lengths_roundtrip_and_wire_safety`: 100 randomized DNS query lengths (`12..=4096` bytes) round-tripped bit-for-bit across unpadded RFC 4648 base64url, RFC 8484 DoH `GET`/`POST`/Response, and fragmented RFC 9250 `DoqStreamParser` streams, plus wire-safety rejections (short frames, CRLF header injection, padded/non-canonical base64url, wrong `Content-Type`, non-200 status).
     - `proof_doq_mandatory_msg_id_zero_enforcement`: 100 non-zero DNS message IDs (`0x0001`, `0x0080`, `0x0100`, `0x8000`, `0xFFFF`, plus 95 random) strictly rejected with `DnsTransportError::NonZeroDoqMessageId` across `encode_doq_message`, `decode_doq_message`, and `DoqStreamParser`.
     - `proof_doh_doq_circuit_breaker_failover_and_recovery`: proves `Healthy -> Degraded -> CircuitOpen` transitions, automatic DoQ-to-DoH failover, `NoAvailableDnsUpstream` when all circuits are open, half-open recovery with original `msg_id` restoration, and `max_backoff_ms` exponential backoff capping.

## Verification

- `rustc --edition=2021 --test -D warnings tests/formal_sexnet_security.rs -o /tmp/t_formal_net && /tmp/t_formal_net`: **PASS** (`30 passed; 0 failed; 0 ignored`, 0 compiler warnings).
