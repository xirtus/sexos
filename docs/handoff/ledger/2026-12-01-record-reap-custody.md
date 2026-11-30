# 2026-12-01 Record stop and reaping custody

- Generated tables exercise production stop, reap and evict against real scheduler custody. Each live row starts attached, exited but attached, switching out, or dead. The checks cover retained pages and credits, tenant eviction, per-tick release limits, eventual reclamation and single accounting.
- Loom interleaves reap with final custody release and checks that page reclamation observes the outgoing core's departure marker. It uses the loom-instrumented production custody word. Page release, mapping changes, stop wakes, stack inspection and credits are host fixtures.
- Run `cargo +stable test --locked --offline --manifest-path fuzz/models/Cargo.toml --test model_record_lifecycle` and repeat with `RUSTFLAGS="--cfg loom"`. The record fn-v1 pin remains for uncovered paths, including actual page-table and pool operations, record startup, mapping switches and syscall authorization.
- Negative control: weakening the reap guard to check only exited in a temporary source copy failed the generated custody test. The unmodified record Loom test passed.
