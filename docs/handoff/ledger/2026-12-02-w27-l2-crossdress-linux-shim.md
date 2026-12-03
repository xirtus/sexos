# Wave 27, Lane 2 — Crossdress Userland Linux/ELF Epoll, io_uring & Futex/Signals Shim

- **Date:** 2026-12-02
- **Branch:** `next-wave/w27-l2-crossdress-linux-shim` (base `b15a640a6`)
- **Worktree:** `.worktrees/next-wave/l2-silk-shell-split`
- **Scope:** `crates/sex-crossdress/src/{epoll_uring_shim.rs,futex_signals.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w27-l2-crossdress-linux-shim.md`

## Summary

1. **Linux `epoll`, Virtual FDs & `io_uring` Shim (`crates/sex-crossdress/src/epoll_uring_shim.rs`, exported in `lib.rs`):**
   - Implemented `#![no_std]` + `alloc` `EpollTable` with `EpollFlags::{In, Out, Err, Hup, Et, Oneshot}` and `EpollCtl::{Add, Mod, Del}`:
     - Level-triggered (default) readiness delivery, edge-triggered (`EPOLLET`) rising-edge latching, and `EPOLLONESHOT` automatic disarm-after-delivery until re-armed by `EpollCtl::Mod`.
     - Implicit `EPOLLERR | EPOLLHUP` reporting regardless of requested interest mask.
   - Implemented virtual descriptor wrappers with direct `EpollTable` sync helpers:
     - `EventFd` (64-bit counter and `EFD_SEMAPHORE` modes, `UINT64_MAX - 1` overflow guard).
     - `TimerFd` (monotonic one-shot and periodic interval expiration tracking).
     - `SocketPair` (bounded bidirectional ring buffers, peer-close `EPOLLHUP` + EOF, `BrokenPipe`).
   - Implemented `IoUringShim` (`SqeOp::{Nop, Read, Write, PollAdd, Timeout, Close}`, `Cqe`, `IpcV2Descriptor`):
     - Translates Linux SQE batches into SexOS zero-copy IPC v2 descriptors and posts ordered CQEs.
     - Enforces `IOSQE_IO_LINK` linked-chain abort on error (`-ECANCELED` for remaining chain entries without dispatching them to IPC v2) while preserving `IOSQE_IO_HARDLINK` continuation and independent subsequent SQEs.

2. **Collar-Jailed Linux `futex` & POSIX Signal Shim (`crates/sex-crossdress/src/futex_signals.rs`, exported in `lib.rs`):**
   - Implemented `#![no_std]` + `alloc` `CollarJail` boundary checking (jail ID isolation, 4-byte alignment, and `[addr_base, addr_limit)` bounds).
   - Implemented `FutexTable`: `FUTEX_WAIT` atomic value-check (`WouldBlock` on mismatch), `FUTEX_WAKE(n)` FIFO + 32-bit bitset matching, `FUTEX_REQUEUE` / `FUTEX_CMP_REQUEUE`, and waiter removal.
   - Implemented `SignalTable` & `SignalFd`: per-thread 64-bit pending/blocked bitmasks, strict unblockable/uncatchable `SIGKILL`/`SIGSTOP` invariants across `sigprocmask`, `sigaction`, `deliver_next`, `sigreturn`, and `signalfd`, `SA_RESTART`/`SA_ONSTACK`/`SA_RESETHAND`/`SA_NODEFER` delivery semantics, and cross-jail signal denial (`CrossJailDenied`).

3. **Unit Tests (15 total):**
   - `epoll_uring_shim::tests` (9 tests): LT repeat delivery, ET rising-edge latching, `EPOLLONESHOT` disarm & `Mod` re-arm, implicit `Err`/`Hup` & `ctl` validation, `EventFd` counter/semaphore, `TimerFd` periodic/one-shot, `SocketPair` bidirectional I/O & HUP, `IoUringShim` IPC v2 translation & `IOSQE_IO_LINK` `-ECANCELED` chain abort, `IOSQE_IO_HARDLINK` continuation.
   - `futex_signals::tests` (6 tests): `FUTEX_WAIT` atomic check & `FUTEX_WAKE` FIFO/bitset, `FUTEX_REQUEUE` & `FUTEX_CMP_REQUEUE`, Collar jail/alignment/bounds enforcement, unblockable/uncatchable `SIGKILL`/`SIGSTOP` invariants, `SA_RESTART`/`SA_ONSTACK`/`sigreturn`, `signalfd` consumption & cross-jail isolation.

## Verification

- `cargo check --locked -p sex-crossdress --target x86_64-unknown-none`: **PASS**, 0 warnings in `sex-crossdress` (`#![no_std]` bare-metal clean).
- `cargo check --locked -p sex-crossdress --lib --profile test --target x86_64-unknown-linux-musl`: **PASS**, 0 warnings in `sex-crossdress`.
- Note: native `cargo test --locked -p sex-crossdress` on this `aarch64-apple-darwin` host cannot compile `sex-pdx` due to unconditional x86_64 `asm!("syscall", ...)` in `sex-pdx`; all 15 new unit tests in `epoll_uring_shim.rs` and `futex_signals.rs` were compiled with `rustc --edition 2021 --test -D warnings` and executed natively on host: **PASS (15/15, 0 warnings)**.
