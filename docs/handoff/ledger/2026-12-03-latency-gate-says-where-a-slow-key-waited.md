# 2026-12-03 The busy-latency gate says where a slow key waited

- Seen (shell split thread, PR #954): since #951 the 4-core busy step of "Desktop
  latency" shows one key of 100 to 165 ms in about a third of runs, idle or loaded, with
  median and p95 unchanged (80 and 84 ms). Before #951: 0 of 12 master-side runs. The
  nightly soak's own key timing shows the same kind of key before #951 as well (9 of 147
  rounds over 30 ms on 2026-11-21 against a 17 ms median), so the cause may be older and
  only more frequent now. The gate's result alone cannot tell which stage waited.
- `scripts/latency_gate.py` keeps, for every timed key, when each piece of the serial
  log reached the host. After both phases it prints, for the slowest and a median key of
  each phase, the log lines between the key and its pixels with their arrival time,
  leaving out lines less than 2 ms after the one before. A long gap names the stage:
  before the first line (the key event, interrupt or Input), between Input and Shell,
  Shell and Spindle, or Spindle and Display.
- No threshold changes here (#1026 moves the comparison to p95).
- First catch (PR #1027, 4 cores, idle phase, key 5 of 40): 112.5 ms against a 79.3 ms
  median, 44 log lines against 21. Display drew the whole screen twice inside that key
  (`[display.repaint] kind=full`, 11 and 12 ms, each followed by a full
  `[display.batch.published]`). The key did not wait in the kernel, Input, Shell or
  Spindle. What asked Display for the two full repaints was not visible: its line came
  less than 2 ms after another and was left out.
- So a key at least a quarter slower than the phase's median (up to three per phase)
  now shows every line, 150 characters each. A median key keeps the short form.
