# 2026-12-01 Program wait reference models

- Added host-side proptest state models for program worker WAIT/WAKE/EXIT/end/timer transitions and the program-record deadline wheel.
- The worker model checks target and address scoping, bounded wake count, wake-before-park handling, deadline expiry, and waiter custody across generated operation histories.
- The record model checks stale bucket bits against current deadlines, including a reused record and a long timer gap.
- Both tests assert source protocol markers so a changed production path prompts model review. They do not execute the entire kernel sources, and the `fn-v1` self-wait pins remain until direct-source coverage is complete.
- Proof: `cargo test --manifest-path fuzz/models/Cargo.toml --test model_program_workers --test model_program_records --locked` (8 passed).
