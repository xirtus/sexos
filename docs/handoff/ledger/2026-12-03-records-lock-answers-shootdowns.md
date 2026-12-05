# 2026-12-03 A core waiting for the records lock answers shootdowns

- Seen: the nightly soak (2 cores, fault injection) has ended in its first round every
  night since 2026-11-22: `spawn hum 10` never reported `[shell.records.spawned] live=10`,
  and the log stops at Files' `[files.program.file] bytes=21680`. Last green: 2026-11-21.
- Cause: 338486bf ("load copies in single frames", on master between the green run of
  2026-11-21 and the red one of 2026-11-22) made
  `boot_memory::program_image` map single frames into the kernel's copy window, with a
  shootdown that waits for every core, when the copy is made and again when it drops.
  `program_records::start` makes and drops the copy while it holds the records lock with
  interrupts off. Records run on the guest core (core 1 with two or more cores). As soon
  as the first record is admitted, that core dispatches it, `before_dispatch` waits for
  the same lock with interrupts off, and it never answers the shootdown the lock's holder
  is waiting for. Both cores stop. One core never sends a shootdown, so the records gate
  (1 core) and every other user of `spawn` in CI passed.
- On hardware this is any `spawn NAME N` on a machine with two or more cores, the x17
  included: the machine stops.
- `program_records::lock` answers shootdowns while it waits (`smp::tlb::service`), as the
  pager's and the app table's lock waits already do.
- `scripts/program_rows_full_gate.py --program ...` (4 cores in CI) now ends with
  `spawn hum 10`, `stopall force` and a census with nothing left behind, so a regular CI
  run meets this path on several cores. `tests/model_program_records.rs` holds the lock's
  wait to answering.
- Proof to read from CI: the soak started by hand on this branch gets past round 1.
