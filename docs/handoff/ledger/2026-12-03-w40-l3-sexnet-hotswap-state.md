# Wave 40 Lane 3 (W40-L3) Handoff Ledger — `SexNet` Zero-Drop Live Hotswap State Capsule

- **Date:** 2026-12-03
- **Wave / Lane:** Wave 40 / Lane 3 (`W40-L3`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Branch:** `next-wave/w40-l3-sexnet-hotswap-state`
- **Base Commit:** `307894210`

## Deliverables

1. **`servers/sexnet/src/hotswap_state.rs`** — Pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, `+soft-float`-safe, zero-external-dependency `SexNet` Zero-Drop Live Hotswap State Capsule implementing:
   - **`PreservedTcpSocket`**: Captures active TCP/H2/H3 sockets (`socket_id`, `owner_pd`, local/remote `NetEndpoint`, `TcpConnState`, `SocketAlpn`, `snd_nxt`, `rcv_nxt`, `cwnd`, `ssthresh`, `rcv_wnd`, and bounded `unread_bytes` receive buffer).
   - **`PreservedWgPeer` & `WgKeyMaterial` & `WgNonceFloor`**: Captures active WireGuard tunnels (`peer_id`, `session_key_epoch`, 256-bit `tx_key`/`rx_key`, monotonic `tx_nonce` & `rx_nonce_max`, 64-bit `replay_bitmap`, and optional endpoint).
     - Enforces **strict monotonic nonce & session-epoch non-regression** against `WgNonceFloor` on hydrate (`WgNonceRegression`, `WgEpochRegression`), while permitting fresh nonce counters after a higher-epoch rekey.
     - Enforces 64-bit sliding anti-replay window across hotswap (`check_and_accept_rx_nonce`) and rejects zero keys (`ZeroWgKey`) or duplicate peers (`DuplicateWgPeer`).
     - Custom `Debug` on `WgKeyMaterial` and `PreservedWgPeer` redacts all session keys as `WgKeyMaterial([REDACTED])` (zero plaintext key bytes leaked in logs).
   - **`PreservedDnsEntry`**: Captures DoH/DoQ DNS cache entries (positive & negative) and deterministically prunes expired entries (`expires_at_ms <= now_ms`) on hydrate, reporting `dns_entries_pruned`.
   - **`PreservedSsrfPolicy` & `SsrfAllowRule`**: Captures Collar SSRF egress allowlist rules with CIDR prefix validation and cloud metadata blocking (`169.254.169.254`, `fd00:ec2::254`, `::ffff:169.254.169.254`), **always re-enforcing fail-closed** on both export and hydrate (`SsrfFailOpenForbidden`).
   - **`NetHotswapCapsule`, `export_net_state`, `hydrate_net_state`**: Deterministic little-endian binary codec (`SXNETHS1`, v1) with pure-integer FIPS 180-4 `sha256` integrity trailer verified in constant time (`ct_eq_32`) before trusting payload fields, rejecting bit-flips, truncation, and trailing bytes.
   - **10 unit tests** covering FIPS 180-4 SHA-256 vector, TCP/H2/H3 sequence/window/unread buffer preservation, WireGuard monotonic nonce & 64-bit replay-window preservation, TX/RX nonce & epoch regression refusal, higher-epoch rekey allowance, expired DNS pruning, Collar SSRF fail-closed preservation & fail-open refusal, tampered checksum refusal, zero-plaintext `Debug` key redaction, and zero-key/duplicate-ID rejection.

2. **`servers/sexnet/src/net_pipeline.rs`** — Mounted `#[path = "hotswap_state.rs"] pub mod hotswap_state;` without touching SHA-256-pinned `servers/sexnet/src/main.rs`.

3. **`docs/handoff/ledger/2026-12-03-w40-l3-sexnet-hotswap-state.md`** (this ledger).

## Verification

Commands run in `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`:

```sh
rustc --edition=2021 --test -D warnings servers/sexnet/src/hotswap_state.rs -o /tmp/w40_l3_test && /tmp/w40_l3_test
rustc --edition=2021 --test -D warnings servers/sexnet/src/net_pipeline.rs -o /tmp/w40_l3_pipe_test && /tmp/w40_l3_pipe_test
python3 -m unittest -v scripts/tests/test_self_wait_source.py
```

Results:
- **`servers/sexnet/src/hotswap_state.rs` (`-D warnings`):** `PASS` (`10 passed; 0 failed`)
- **`servers/sexnet/src/net_pipeline.rs` (`-D warnings`, with `hotswap_state` mounted):** `PASS` (`40 passed; 0 failed`)
- **`scripts/tests/test_self_wait_source.py`:** `PASS` (`Ran 16 tests in 3.595s`, `OK`; zero SHA-256 pin regressions, `servers/sexnet/src/main.rs` untouched)
