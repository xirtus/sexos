# 2026-12-01 Worker wait and run teardown host harness

- The harness executes the kernel's WAIT, WAKE and EXIT syscall arms, worker lookup, end, faulted, all_dead, wake_at and poll with the production custody word and deadline. The host substitutes the scheduler switch, table lock, domain registry and user-memory boundary.
- A deterministic interleaving delivers WAKE as the WAIT registration lock drops, before park. Other checks cover rejected waits and exits, expiry at the wait cap, join-word publication, deadline cancellation, fault propagation, row isolation and final stack departure.
- The worker fn-v1 pin remains. Worker spawn/reuse, the live-run check, scheduler handoff, and hardware stack switching are outside this harness. Run with `cargo +stable test --locked --offline --manifest-path fuzz/models/Cargo.toml --test model_worker_lifecycle`.
- Negative control: a temporary source copy with the unpark removed from wake_at failed the worker lifecycle test. The complete offline host suite passed 61 tests.
