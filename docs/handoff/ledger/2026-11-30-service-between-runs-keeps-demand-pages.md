# 2026-11-30 A service between two runs keeps its demand pages, and a dead one holds no row

- Seen on the x17 (tests 59 and 61): after a live swap of Bell, every program row whose
  window was then closed stayed in use ("Every program window is in use"). Test 62, the
  same steps without the swap: 12 programs opened, closed, the next one started.
- Cause, read from the code (the x17 run that shows it in the log is still to come):
  Bell is both a restartable service and a client of the pager (`init_paging`, demand
  range, exit watch). When Bell's task ends, the exit watch tells the pager, and the
  pager's cleanup closes the range of a dead target for good. A restarted Bell is meant
  to keep those pages (`paging_probe::check_retained` reads one after every message).
  With no device reset the service is back one tick later and the pager is usually told
  "live"; on the x17 Bell's sound device takes a function-level reset, the kernel waits
  100 ms, and the pager closes the range in that time. The new Bell then faults on its
  first message, never answers again, and its ack is one of the five every row needs.
- `task_exit::validate`: a service that starts again (`service_restart::starts_again`:
  restartable and not given up on) is live to its pager between two runs. No exit notice
  is sent for it and `paging::cleanup` refuses. Once the kernel gives up on the service
  it is a dead target as before.
- `app_resources::poll_exit_notifications`: a holder the kernel has given up on
  (`service_restart::gone`) is acked by the kernel, for exits and for rebirths, logged as
  `[app.service.ack] ... gone=1`. It runs no more and starts from its pristine image if
  it is ever swapped back in, as any restarted holder does. Before, one service that
  kept crashing held every program row until the next boot.
- Tests: `tests/task_exit_lifecycle.rs` (dead between two runs: no notice, cleanup
  refused; given up on: notice), `tests/app_resources_runtime.rs` (a gone holder's bit is
  set by the poll), `scripts/tether_gate.py` (after the swap of Bell a program's row is
  released twice and Bell's own ack is in the log, not `gone=1`).
