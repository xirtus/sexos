# Wave 36 Lane 4 — Live Tether `SXP9` over WireGuard Encrypted Peer Tunnel

- **Date:** 2026-12-03
- **Lane:** W36-L4
- **Branch:** `next-wave/w36-l4-tether-x9-wireguard-pipe`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Scope:** `apps/tether/src/x9_wireguard_tunnel.rs`, `apps/tether/src/main.rs`, `docs/handoff/ledger/2026-12-03-w36-l4-tether-x9-wireguard-pipe.md`

## Summary

Implemented Tether's **`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`** Live `SXP9` over WireGuard Encrypted Peer Tunnel in `apps/tether/src/x9_wireguard_tunnel.rs` and wired `pub mod x9_wireguard_tunnel;` into `apps/tether/src/main.rs`:

1. **Core Exported Types:** `X9WireGuardTunnel`, `TunnelChannel` (`RemoteAudio`, `RemoteWebGpu240Hz`, `TabTeleportSxtp`, `ContinuitySxcn`), `TunnelPacket`, and `TunnelMetrics` (alongside `TunnelConfig`, `TunnelRole`, `TunnelState`, `TunnelError`, `TunnelEvent`, `WireGuardPacketKind`, and `AntiReplayWindow`).
2. **Multi-Channel `SXP9` Multiplexing & Strict Priority Scheduling:** Wraps each channel payload in an `SXP9` frame (`FrameFlags::ENCRYPTED`) mapped to canonical stream IDs (`2` = `RemoteAudio`, `3` = `RemoteWebGpu240Hz`, `5` = `ContinuitySxcn`, `6` = `TabTeleportSxtp`). Drains outbound fragments in strict priority order (`RemoteAudio > RemoteWebGpu240Hz > TabTeleportSxtp > ContinuitySxcn`), allowing 240 Hz Remote WebGPU frames to preempt remaining fragments of bulk `SXCN` clipboard transfers.
3. **MTU 1280-Byte Fragmentation & Bounded Out-of-Order Reassembly:** Fragments every `SXP9` frame into `<= 1232`-byte chunks so every sealed WireGuard datagram (`16B outer AAD + 16B frag header + chunk + 16B tag`) fits strictly within `TUNNEL_MTU = 1280` bytes. Reassembles out-of-order fragments with bounded slot/byte caps and stale-slot eviction.
4. **Pure-Rust Authenticated Encryption (ChaCha20 + Constant-Time HMAC-SHA256-128):** Domain-separated SHA-256 directional key schedule (`i2r`/`r2i` encryption + auth keys, epoch-0 handshake key + per-epoch transport keys), RFC 8439 ChaCha20 stream cipher, and constant-time 16-byte HMAC-SHA256-128 Encrypt-then-MAC tag verification over outer header AAD + ciphertext.
5. **Strict 64-bit Sliding Anti-Replay Window:** RFC 6479 / WireGuard-style 64-bit bitmap window (`AntiReplayWindow`) that pre-checks counters and only mutates window state after AEAD tag verification succeeds, preventing forged-packet window poisoning.
6. **Keepalive Heartbeats & Exponential Reconnect Backoff:** Emits authenticated `Keepalive` heartbeats at `keepalive_interval_ms`, transitions to `TunnelState::Reconnecting` on `keepalive_timeout_ms`, and drives capped exponential reconnect backoff (`500ms -> 1000ms -> 2000ms ... <= 30000ms`) with fresh epoch handshakes that rotate transport keys and reset backoff on recovery.

## Verification

- `rustc --edition=2021 --test -D warnings apps/tether/src/x9_wireguard_tunnel.rs -o /tmp/w36_l4_test && /tmp/w36_l4_test`: **0 warnings, 16/16 passed** (10 new `x9_wireguard_tunnel` unit tests + 6 transitive `x9_proto` tests).
- `cargo check --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -p tether`: **0 warnings, PASS** (`Finished dev profile in 0.84s`).

## Files Touched

- `apps/tether/src/x9_wireguard_tunnel.rs` (created)
- `apps/tether/src/main.rs` (wired `pub mod x9_wireguard_tunnel;`)
- `docs/handoff/ledger/2026-12-03-w36-l4-tether-x9-wireguard-pipe.md` (created)
