# Shell close requests back off and notice a run that already ended

Date: 2026-12-05. Thread: "Land the Shell split".

Seen on the x17 (image v351, 47 minutes up): the Shell sent Close to Quil (program 9,
route 41) every 16 ms without end. Each send was refused (`accepted=0`), each wrote a log
line, and the log grew by about 5 KiB a second. Quil's domain took no messages, the Shell
held no exit notice for it, and the retry had no limit.

What changed (`servers/silk-shell/src/app_custody.rs`, `shell/app_lifecycle.rs`):

- Retries are paced: 16 ms after the first Close, then doubling to one a second. The Shell
  still owns the close until the kernel attests death or the app declines; it only asks
  more slowly. Asking again while a close is pending sends nothing extra.
- A refused Close makes the Shell ask the kernel for that run's lifecycle record. If the
  kernel says the run has ended, the Shell treats that like the exit notice and runs the
  normal cleanup (`[shell.app.close.ended] reason=kernel_record`). A lost or never-sent
  exit notice no longer leaves a dead window with a close that can never finish.
- `[shell.app.close.send]` is written for the first send, a changed outcome and each
  doubling of the count, and now carries `status=`, `try=` and `next_ms=`. The status tells
  a parked or ended domain from a full inbox the next time this is seen.

Not changed: an ordinary program that ignores Close for five seconds is still ended; the
built-in apps are still never forced, because they may hold unsaved work.

Tests: `scripts/shell_app_cleanup_host_gate.sh` (two new cases in
`tests/shell_app_cleanup.rs`: pacing and log count; cleanup from the kernel's record).

Open: why Quil's domain refused messages on the x17. The new status field and the
`close.ended` line will say whether it had ended (missed notice) or was parked.
