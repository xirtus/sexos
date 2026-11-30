# 2026-11-30 A program row that stays in use says what it waits for

- Why: on the x17 (test 61) fourteen program rows stayed in use after their windows
  closed. The kernel re-sent the exit notice to the pager eight times a second for each
  row and logged every send, so within seconds the newest part of the boot log (all that
  `hw` can search besides its start) held nothing else: the swap of Bell, the program
  starts, and the first notices and acks had scrolled out, and the line that would name
  the service a row waited for did not exist.
- `[app.exit.notice]` now carries `accepted=` (a refused send is logged too: the holder's
  inbox was full), `tries=`, the row's `acked=` and `required=` masks and the holder's
  `queued=` requests. It is printed for the first three sends to a holder and then at
  each doubling of the tries (4, 8 ... 128): nine lines per holder and row at most.
- `[app.retire.waits] target= task= why= status= acked= required=`: the pager's release
  call says once per reason why it is told "not yet". `why=1` a holder has not acked,
  `why=2` the pager's own demand ranges are not cleaned up, `why=3` a task of the run is
  still on a core (or the run is alive).
- `scripts/tether_gate.py`: after the live swap of Bell a program opens, its window
  closes and the row must be released, twice. Both x17 failures began with that swap and
  no gate looked at a row afterwards.
- `scripts/program_rows_full_gate.py` prints every refusal with the starts and releases
  before it. The extra refusal in its first CI run is `stdhello` itself: each run asks
  Shell to start a program that does not exist, and the last one is refused for want of
  a row instead (`[shell.launch.denied] parent=63 reason=no_free_row`).
- No rule changed: same sends, same retries, same order of checks in `retire`.
