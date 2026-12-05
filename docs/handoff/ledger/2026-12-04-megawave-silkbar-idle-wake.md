# Megawave port: SilkBar idle wake reduction

From Gemini's `backup/megawave/integrated`, wave 1 commit 3a0c9090 ("SilkBar idle wake reduction"),
brought as a diff on top of master.

## What came over
- `servers/silkbar/src/idle_wake.rs`: pure planner. When SilkBar is quiet (no message this pass,
  no deferred boot init, no Bell list reply pending, no civil-clock update pending, not in the
  force-stall proof mode, real ticks advancing, boot clock sends done) it sleeps up to the
  kernel's `MAX_TICKS` (64) instead of 8, cut short at the next clock-cadence boundary.
  Otherwise it keeps the old 8-tick sleep.
- `main.rs`: uses the planner for `sys_wait_self_ticks`, and credits the clock cadence with
  the real ticks that passed (`delta / 8`, at least 1, at most the threshold) instead of one
  step per pass, so longer sleeps keep the clock on time.
- A CI step running the planner's host tests.

## Left out
- `status_pills.rs` comes in the library-modules PR, not here.

## Tests
`rustc --test servers/silkbar/src/idle_wake.rs` (5 pass); image build of silkbar for
`x86_64-sex.json`, `scripts/key_bytes.py` clean; `scripts/display_ready_protocol_gate.sh`;
`scripts/tests/test_self_wait_source.py`, `test_host_source_wiring.py`, `test_silkbar_clock_gate.py`.
