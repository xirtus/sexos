# 2026-12-03 The nightly loom job finishes: the three-thread timed wait has a bound

- Seen: "Lock-free structures (loom)" was cancelled at its 90 minutes in every scheduled
  run since at least 2026-11-20, always inside
  `a_timed_wait_raced_by_its_timer_and_an_ipc_wake_ends_runnable` (owner, timer and IPC
  wake: three threads). Nightly runs explore without a preemption bound; pull requests
  use 3 and pass.
- Measured here on that model alone: bound 3, a few seconds; 4, about 25 s; 5, 310 s;
  no bound, not within 90 minutes on the runner.
- `model_bounded(5, ..)` in `tests/model_loom_scheduler.rs` caps that one model at 5
  preemptions; `LOOM_MAX_PREEMPTIONS` still lowers it. Every other loom model stays
  unbounded at night.
- With nightly settings the three loom test files now end in 404 s here (scheduler 372 s,
  v2 28 s, queues under 1 s).
