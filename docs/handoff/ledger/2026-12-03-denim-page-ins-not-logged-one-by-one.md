# 2026-12-03 Compressed-memory page-ins are not logged one by one

- Seen: the scheduled "Heap over twice the RAM at 12 GiB" proof has never finished
  (red in every scheduled run since it was added on 2026-11-22). In the runs of
  2026-11-30 and 2026-12-02 the fill reached 31,744 MiB in about 19 minutes of guest
  time, then the read-back brought in about 3.1 million of 10.7 million pages in the
  remaining four and a half hours: roughly 200 page-ins a second, under KVM.
- Cause: every touch of a page Denim holds wrote three kernel log lines,
  `[paging.fault.trap]`, `[paging.fault.pending]` and `[paging.fault.completed]`, about
  260 bytes. Serial output costs 17 us a byte under nested KVM (`serial::write_string`)
  and 87 us a byte on a 115200 baud UART, so the log, not the fault, set the rate: about
  4 ms a page in CI. The same lines also pushed everything else out of the boot log's
  newest part whenever a program came back from compressed memory.
- `denim::logged(which)`: for a page Denim holds, each of the three lines is printed for
  the first four faults and then at each doubling of the count. Faults of the pager's
  own clients (sext: Bell, Kaleidoscope), stack growth and fatal faults log as before;
  the paging proofs read those.
- `scripts/denim_double_gate.py` fails when a run logs 100 or more
  `[paging.fault.completed]` lines, and reports `fault_lines`.
- Expected, to be read from CI: the 1 GiB proof's `verify_s` (532 s for 524,287 page-ins
  before) drops by a large factor, and the 12 GiB proof finishes inside its 300 minutes.
