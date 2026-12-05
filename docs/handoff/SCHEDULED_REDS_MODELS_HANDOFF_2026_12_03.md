# Models and proofs touched by the scheduled-reds fixes (2026-12-03)

For whoever works in `fuzz/models` and `tests/` (Codex Sol this week). Nothing here changes
a protocol table; `SCHEDULER_PROTOCOL` in `tests/model_scheduler_wait.rs` is untouched.

- `fuzz/models/build.rs`: one more rewrite at the end of `main`. It writes
  `kani_inbox.rs`, a copy of `kernel/src/ipc_v2/inbox.rs` with `MESSAGES` 4, `REPLIES` 2
  and `CALLERS` 4. The build fails if one of those three `pub const` lines is no longer
  found, so a change to them in the kernel needs the matching line here.
- `fuzz/models/src/lib.rs`: `pub mod inbox_small` (Kani only) includes that copy, beside
  the full-size `pub mod inbox`.
- `tests/model_kani.rs`: `one_call_one_answer_to_that_caller` runs on `inbox_small`
  (unwind 6), and `two_callers_stay_separate_and_a_refund_is_exact` is new.
  `an_answer_needs_a_call` still runs on the full-size inbox (unwind 130). A proof with a
  symbolic caller id on the full-size inbox runs CBMC out of memory; use `inbox_small`.
- `.github/workflows/assurance.yml`: pull requests also prove
  `one_call_one_answer_to_that_caller`.
- `tests/model_loom_scheduler.rs`: `model_bounded(most, ..)` beside `model(..)`;
  `a_timed_wait_raced_by_its_timer_and_an_ipc_wake_ends_runnable` uses it with 5. A new
  model with three threads should use it too unless it ends without a bound in minutes.
- `tests/model_program_records.rs`: one source check at the end,
  `a_core_waiting_for_the_records_lock_answers_shootdowns`. If the records lock is
  modelled later, that property belongs in the model: a waiter with interrupts off must
  answer shootdowns, because `start` sends them while it holds the lock.
- `tests/pagefault_register_transport.rs`: the Denim double gained
  `pub fn logged(_:usize)->bool{true}`.

Kani 0.68.0 installs in a cloud container (`cargo install --locked kani-verifier`, then
`cargo kani setup`), so a heavy proof can be tried under `ulimit -v` before it meets the
nightly runner.
