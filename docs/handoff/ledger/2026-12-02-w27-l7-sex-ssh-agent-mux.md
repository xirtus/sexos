# Wave 27, Lane 7 — SexSSH Agent Protocol & ControlMaster Channel Multiplexer

- **Branch**: `next-wave/w27-l7-sex-ssh-agent-mux`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`
- **Write Scope**: `crates/sex-ssh/src/{ssh_agent.rs,control_mux.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w27-l7-sex-ssh-agent-mux.md`

## Summary of Changes

1. **RFC `draft-miller-ssh-agent` Wire Protocol & Collar Key Store (`crates/sex-ssh/src/ssh_agent.rs`)**:
   - `#![no_std]` + `alloc` implementation of `SshAgent`, `AgentMsg::{RequestIdentities, SignRequest, AddIdentity, RemoveIdentity, Lock, Unlock}`, `AgentReply`, `KeyConstraint::{LifetimeSecs, ConfirmCollar}`, and `CollarConsent` / `CollarSignPrompt`.
   - Strict bounds-checked 4-byte length-prefixed framing (`encode_packet`, `decode_packet`, `encode_reply`, `decode_reply`) with `MAX_AGENT_PACKET_LEN` (256 KiB), checked arithmetic, and trailing-byte rejection (zero panics on truncated/malformed input).
   - Passphrase lock/unlock seals in-memory Ed25519 secret material with AES-256-GCM (`AeadInPlace` bound to the public key blob as AAD), zeroizes plaintext secret key bytes via volatile writes + `compiler_fence(Ordering::SeqCst)`, hides identities, and refuses signing while locked.
   - Enforces monotonic `LifetimeSecs` expiry pruning and explicit `ConfirmCollar` user consent before signing.
   - Added 7 unit tests covering wire round-trip, Ed25519 add/sign/verify/remove, lock/unlock gating, `ConfirmCollar` consent, lifetime expiry, mismatched keypairs, and malformed/truncated packet safety.

2. **OpenSSH `ControlMaster` 0-RTT Session Multiplexer (`crates/sex-ssh/src/control_mux.rs`)**:
   - `#![no_std]` + `alloc` implementation of `ControlMux`, `MuxChannel`, `MuxChannelKind::{Shell, Exec, DirectTcpIp, SubsystemSftp}`, `MuxConfig`, `MuxEvent`, and `MuxError`.
   - Multiplexes up to `max_channels` concurrent RFC 4254 logical channels over one live authenticated transport with 0-RTT `SSH_MSG_CHANNEL_OPEN` emission and automatic post-confirmation request pipelining (`pty-req` + `shell`, `exec`, `subsystem "sftp"`).
   - Independent per-channel RFC 4254 send/receive flow-control windows (`pending_send` buffering + `SSH_MSG_CHANNEL_WINDOW_ADJUST` replenishment + `WindowExceeded` guard).
   - `tick(now_secs)` drives `keepalive@openssh.com` liveness probes (`KeepaliveDead` after `keepalive_max_missed`) and idle `ControlPersist` expiration (`PersistExpired` after `control_persist_secs` with 0 active channels).
   - Clean bidirectional `SSH_MSG_CHANNEL_EOF` (deferred until buffered bytes drain) and reciprocal `SSH_MSG_CHANNEL_CLOSE` teardown that reaps closed channel slots.
   - Added 5 unit tests covering 0-RTT multi-channel open & capacity limits, per-channel RFC 4254 windowing, keepalive & `ControlPersist` timeouts, open-failure / exit-status / extended stderr data, and malformed packet safety.

3. **Module Wiring (`crates/sex-ssh/src/lib.rs`)**:
   - Exported `pub mod ssh_agent;` and `pub mod control_mux;`.

## Verification Results

- `cargo check --locked -p sex-ssh`: **PASS** (0 warnings, `#![no_std]` clean).
- `cargo test --locked -p sex-ssh -- ssh_agent control_mux`: **PASS** (12 passed, 0 failed, 0 warnings in `sex-ssh`).
  - Note: the 3 pre-existing `sshd` integration tests in `crates/sex-ssh/src/tests.rs` require root/passwordless `sudo -n /usr/sbin/sshd` on macOS; the non-sshd existing test (`a_resize_before_the_session_opens_sizes_the_shell_instead`) also passes (13/13 pure unit tests pass).
