# 2026-11-30 K1e part 1: one inbox per domain (kernel pass 2)

- Finding: K1b-K1d (services on IPC v2) and K2a/b (lifecycle notifications) never landed,
  so "delete the mailbox" could not be a deletion alone. K1e is split in two. This part
  replaces the mailbox machinery inside the kernel and changes no ABI; part 2 moves
  sex-pdx onto syscall 105 and removes syscalls 100/101/28/29 (the named ABI change).
- Added `kernel/src/ipc_v2/inbox.rs`: each domain's own mailbox as a pure state machine.
  256 requests, 16 answers with room of their own, and a count of answers owed per caller
  (128 callers at once), all under one lock, with lock-free counts for a task deciding
  whether to sleep and for the hang watch.
- Added `kernel/src/ipc/mailbox.rs`: `call`, `reply`, `notify`. It checks who may send,
  stamps the sender domain and task, and wakes the receiver. The wake protocol is the one
  the scheduler model already covers (SCHEDULER_PROTOCOL unchanged).
- Removed: `message_ring`, `signal_ring`, `incoming_replies`, `ReplyCredits`, `MessageType`,
  `ipc::router`, `ipc::state`, `ipc::messages`, `GraphEdge`/`resolve_edge`/`traverse_edge`/
  `safe_pdx_call`/`route_signal`, `graphics::handoff`, the unused page fault queue. The
  kernel is 24,213 non-blank lines (was 24,670). The line budget is left at 24,700 here
  so this does not conflict with #943, and comes down in part 2.
- Behaviour kept: syscalls 0, 28, 29, 53, 70, 100-103 keep their numbers and registers, so
  programs already in `/bin` on the x17 run unchanged. Kernel events (app exit, reborn,
  task exit, ACPI, PCI power, pressure, crash notice, Denim, device interrupt, framebuffer)
  arrive as before, from domain 0.
- Behaviour changed for the better: an owed-answer entry that owes nothing is free for
  the next caller. The old credit table kept an entry until its owner restarted, so a
  service could be called by at most 128 distinct domains per run.
- A caller's entry stays its own while an answer to it is being sent (`settle`, then `sent`
  or `refund`), so an answer that finds no room is always owed again, also when every
  other entry is taken in between (review finding on #951).
- Service restart tells each caller still owed an answer exactly once with try-locks
  only (timer context), and asks again on the next tick when a lock is held.
- Tests: `tests/ipc_v2_inbox.rs` (17), `tests/mailbox_runtime.rs` (12, the production
  mailbox over doubles), `tests/model_inbox.rs` (proptest against reference queues), two
  Kani proofs in `tests/model_kani.rs` (`an_answer_needs_a_call`,
  `one_call_one_answer_to_that_caller`), six compiled mutants in
  `scripts/reply_sender_host_gate.sh`. Removed with their subject: `tests/reply_credit.rs`,
  `tests/model_reply_credit.rs`, `tests/reply_sender_runtime.rs`, and three phase tests
  that no gate built.
- Not proven here: the x17 run (prove-before-merge, through the OTA thread).
