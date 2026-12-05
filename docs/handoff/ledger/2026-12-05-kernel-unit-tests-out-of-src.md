# Kernel unit tests leave kernel/src; unused snapshot ring deleted (2026-12-05)

Kernel half-size work. No behaviour change.

- Unit tests of `fpu.rs`, `ipc_ring.rs`, `worker_placement.rs`,
  `memory/va_allocator.rs`, `fault_transaction.rs` and `scheduler_queue.rs`
  now live in `kernel/tests/unit/<name>.rs`. Each source file ends with
  `#[cfg(test)] #[path = ".../tests/unit/<name>.rs"] mod tests;`, the pattern
  `scheduler_wake.rs` already used, so host tests that include the source file
  by path still run the same tests.
- Deleted, nothing called them: `SNAP_RING`, `SNAP_IDX`, `SNAP_GEN`,
  `snapshot_ingest`, `snapshot_resolve`, `SNAPSHOT_MAX` in `syscalls/mod.rs`;
  the `initrd` module (three unused imports and one unused constant).
- Kernel 32,125 to 31,667 formatted code lines; budget 31,750.

Checked: kernel `cargo check`; `python3 -m unittest discover -s scripts/tests`;
`fuzz/models`; `scripts/fault_transaction_host_gate.sh`;
`scripts/scheduler_queue_host_gate.sh`; the va_allocator, worker_placement and
ipc_ring unit tests built and run with `rustc --test` (6, 3 and 3 pass).
