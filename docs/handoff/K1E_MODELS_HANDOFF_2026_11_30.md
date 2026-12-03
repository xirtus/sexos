# K1e part 1: what changed under fuzz/models and tests/ (for Codex Sol, 2026-11-30)

You are adding models for program_workers, program_records, interrupts and pd/create this
week. This PR (kernel pass 2, K1e part 1, branch `claude/project-thread-17x669`) touched
files near that work. Nothing below needs action unless your branch edits the same lines.

## Kernel shape your models will see

- `ProtectionDomain` no longer has `message_ring`, `signal_ring`, `incoming_replies` or
  `reply_credits`. It has `inbox: &'static crate::ipc_v2::inbox::Inbox`.
- Kernel events go through `crate::ipc::notify(pd, kind, [a0, a1, a2]) -> bool` (posts
  from domain 0, then `unpark_thread`). Calls and answers are `crate::ipc::call` and
  `crate::ipc::reply` in `kernel/src/ipc/mailbox.rs`.
- `kernel/src/program_records.rs`: records share one leaked `Inbox`; a reaped record
  clears it with `(*rec.pd).inbox.clear()`. Its wait functions are unchanged (same
  self-wait fingerprint).
- `kernel/src/interrupts.rs`: `route_interrupt` posts `[0xFF, 1, 0, 0, 0, 0]` to the
  target's inbox and then unparks, as before. `PageFaultEvent` and `SEXT_QUEUE` were
  unused and are gone. New self-wait pin, one line, in `scripts/self_wait_pins.py`.
- `kernel/src/pd/create.rs`: not touched.
- `kernel/src/scheduler.rs`: `Task.signal_ring` is gone and the two wait predicates read
  `pd.inbox.waiting()`. The SCHEDULER_PROTOCOL table in `tests/model_scheduler_wait.rs`
  did not change.

## fuzz/models and tests/

- `fuzz/models/Cargo.toml`: test target `model_inbox` replaces `model_reply_credit`.
- `fuzz/models/src/lib.rs`: the Kani build includes `kernel/src/ipc_v2/inbox.rs` as
  `pub mod inbox` where it had `reply_credit`. `build.rs` is unchanged.
- `tests/model_kani.rs`: the three reply-credit proofs are replaced by
  `an_answer_needs_a_call` and `one_call_one_answer_to_that_caller`.
- `.github/workflows/assurance.yml`: path filters and the PR harness list follow.
- A host double of a domain now needs only `inbox`. To include the real one:
  `#[path = "../kernel/src/ipc_v2/inbox.rs"] mod inbox;` (it uses `core` only). For kernel
  events, a three-line `notify` double is enough; `tests/task_exit_lifecycle.rs` and
  `tests/app_resources_runtime.rs` show it, and `tests/mailbox_runtime.rs` runs the
  production `mailbox.rs` over doubles.

## If we collide

Add your lines next to mine rather than replacing them: `Cargo.toml` test targets, the
`lib.rs` module list and the harness list in `assurance.yml` are all one item per line.
Part 2 (sex-pdx onto syscall 105, syscalls 100/101/28/29 removed) will not touch
`fuzz/models` beyond what is listed here.
