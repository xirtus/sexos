# 2026-12-01 Program wait reference models

- Added host-side proptest state models for program worker WAIT/WAKE/EXIT/end/timer transitions and the program-record deadline wheel.
- The worker model checks target and address scoping, bounded wake count, wake-before-park handling, the 64-tick deadline cap, deadline expiry, and waiter custody across generated operation histories.
- The record model checks stale bucket bits against current deadlines, including a reused record and a long timer gap.
- Both tests assert source protocol markers so a changed production path prompts model review. They do not execute the entire kernel sources, and the `fn-v1` self-wait pins remain until direct-source coverage is complete.
- Proof: `cargo test --manifest-path fuzz/models/Cargo.toml --test model_program_workers --test model_program_records --locked` (9 passed).
- The host timer harness also compiles the production worker `wake_at` and `poll`, record `armed` and `poll`, and the production `Deadline`. Generated worker tables check filtering, wake limits, cancellation, expiry and lock contention. The record fixture crosses a wheel-word boundary and exercises stale bits, free rows, skipped polling and a gap longer than a wheel rotation.
- Scheduler callbacks and record reaping are host fixtures. The worker syscall and run-end paths retain reference-model coverage. The host suite passed 58 tests with `cargo +stable test --offline --manifest-path fuzz/models/Cargo.toml`.
