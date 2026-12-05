# Async Rust on SexOS: tokio over mio, hyper (2026-12-05, mega wave lane L06 slices 1-3)

Ordinary async Rust programs (tokio's multi-threaded runtime, hyper HTTP/1.1 client and
server) build for `x86_64-sex-std.json` and run unchanged.

- mio: crates.io's own 1.2.5. It already knows std's Hermit target: `poll(2)` selector,
  `eventfd` waker, sockets through `libc`'s `sys_*` names, which sex-std answers.
- tokio 1.54.1 and socket2 0.6.5 are vendored with small cfg patches (Hermit treated as
  WASI p2): `vendor/*/SEXOS_CHANGES.md`.
- sex-std (`crates/sex-std/src/net_ready.rs`, `sys.rs`):
  - `sys_eventfd` (was ENOSYS): Linux rules, semaphore and non-blocking modes, fcntl/ioctl.
  - The readiness bell: eventfd writes and pipe writes/closes ring one per-program word;
    `sys_poll` sleeps on it (futex) instead of yielding then sleeping 1 ms blind, so a
    tokio waker from another thread ends a worker's poll at once. A set holding sockets
    or the console still looks again each millisecond (sexnet tells programs nothing on
    its own), after 64 yielding rounds as before.
  - errno: socket calls, poll, read/write/close/dup/fcntl/ioctl set `errno` on failure
    as well as answering `-errno` (mio and socket2 read `errno` through libc).
  - `getsockopt(SO_TYPE)` answers the socket's type.
- apps/stdnet-async: the smoke program and a 64-byte echo benchmark; checked by
  scripts/program_std_gate.py (twice, plus one recorded benchmark run).

Not yet: a sexnet readiness op (one call for many flows, real send room for POLLOUT),
in-program rustls (needs a pure-Rust crypto provider; sexnet's TLS via sys_tls_start
works today), listeners on port 0 (EADDRNOTAVAIL as before).
