# 2026-11-30 sex-net: server keep-alives, graceful close in std

Zebra on the x17 (test 56) lost replies two ways:

- **A non-streamed reply was reset at exactly 30.0 s.** smoltcp's 30 s flow timeout
  counts silence from the peer. A client waiting for a slow reply sends nothing, so
  the flow was dropped while Zebra was still generating.
  - Fix: sexnet turns keep-alives (every 10 s) on for every flow a program accepts.
    Each keep-alive draws an ACK, so only a peer that has really gone is dropped.
- **A stream was cut near its end (37 s for 140 tokens).** `std` dropped a TCP
  connection with CLOSE alone. sexnet resets a flow that was not shut down, which
  threw away the end of the reply that had not left yet.
  - Fix: `sex-std` sends the FIN (SHUTDOWN) first when a connected stream is dropped,
    as `close` does on other systems. sexnet then lets the flow finish on its own.
- **Same-machine flows** (Vegavis on Zebra) get keep-alives at connect too. smoltcp
  does not count the other end's keep-alives as hearing from it, so a local client
  has to send its own.
- **Flows to other machines** stay as before (keep-alives only for Spindle's
  flows): the Qupid exit problem of 2026-11-25 still stands.
- **Test:** `loopback_server_keep_alive_outlives_silence_and_closes_gracefully`.
- Also bumps the Zebra pin to 416374a (shared-prefix keep #15, stream keep-alive #16, room to answer #9).
- Zebra's window said "Program": a std run knows only the words typed after its name
  (argv[0] is always "program"). `sex_std::name_window(b"Zebra")` names the console
  window (at once, or when it opens); apps/zebra calls it first thing.
- `[app.program.memory]` was one serial line per 256-page grant: Zebra loading 2 GB
  wrote about 2,000 of them and pushed everything else out of `hw`'s window. The kernel
  now logs one line per 64 MiB held, plus every grant near the end of free memory or
  of the run's window (program_heap_gate reads those).
- **Idle flows no longer time out at all** (as on Linux). sex-net turns smoltcp's
  30 s timeout off for an Established or CloseWait flow with nothing queued and no
  keep-alives, and back on as soon as data is queued, so the timeout covers only
  connecting, closing, unacknowledged data and keep-alive flows (whose peer answers
  every probe). Test: `unacknowledged_data_still_times_out`.
