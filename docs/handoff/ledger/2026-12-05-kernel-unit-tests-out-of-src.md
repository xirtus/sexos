# Kernel unit tests leave kernel/src; unused snapshot ring deleted (2026-12-05)

Kernel half-size work. No behaviour change.

- Unit tests of `fpu.rs`, `ipc_ring.rs`, `worker_placement.rs`,
  `fault_transaction.rs` and `scheduler_queue.rs`
  now live in `kernel/tests/unit/<name>.rs`. Each source file ends with
  `#[cfg(test)] #[path = ".../tests/unit/<name>.rs"] mod tests;`, the pattern
  `scheduler_wake.rs` already used, so host tests that include the source file
  by path still run the same tests.
- Deleted, nothing called them: `SNAP_RING`, `SNAP_IDX`, `SNAP_GEN`,
  `snapshot_ingest`, `snapshot_resolve`, `SNAPSHOT_MAX` in `syscalls/mod.rs`;
  the `initrd` module (three unused imports and one unused constant).
- `memory/va_allocator.rs` keeps its tests inline: `scripts/display_frame_output_host_gate.sh`
  embeds that file as text and rewrites every `#[path]` relative to `tests/`.
- `scripts/syscall_user_pointer_hardening_gate.sh`: its two rows for the deleted
  functions become one row that the snapshot ring stays deleted.
- Kernel 32,422 to 32,053 formatted code lines; budget 32,150 (after the Vulkan kernel pieces, #1088, merged).

Checked: kernel `cargo check`; `python3 -m unittest discover -s scripts/tests`;
`fuzz/models`; `scripts/fault_transaction_host_gate.sh`;
`scripts/scheduler_queue_host_gate.sh`; `python3 scripts/check_architectural_truth.py` (all checks pass);
the worker_placement and ipc_ring unit tests built and run with `rustc --test`.
