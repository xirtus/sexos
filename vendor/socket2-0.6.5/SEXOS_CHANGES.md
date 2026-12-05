# socket2 0.6.5 for SexOS

Upstream: crates.io socket2 0.6.5 (MIT OR Apache-2.0). Patched in Cargo.toml's `[patch.crates-io]`
because tokio's `net` feature needs it and upstream refuses std's Hermit target.

Changes:
- Every `target_os = "wasi"` in `src/` reads `any(target_os = "wasi", target_os = "hermit")`,
  so Hermit builds `sys/unix.rs` like WASI p2; Cargo.toml takes `libc` for Hermit too.
- `src/sys/unix.rs` (`SexOS:` marks): a local `libc` module adds the names Hermit's libc
  lacks (timeval, linger, ip_mreq, ipv6_mreq, SO_TYPE, IPV6_UNICAST_HOPS, IPV6_JOIN/LEAVE_GROUP,
  TCP_KEEP*) with hermit-abi's values; `syscall!` treats any negative answer as failure
  (Hermit answers `-errno`); `fcntl` always gets its third argument.
