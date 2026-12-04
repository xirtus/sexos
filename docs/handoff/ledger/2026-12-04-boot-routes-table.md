# BOOT service routes are a table (2026-12-04)

Kernel half-size plan, stage 1b, first slice. Andreas's condition: every function kept.

- `kernel/src/init.rs` held about 600 lines of hand-written grants between
  `[bootgraph.phase25.begin]` and `[bootgraph.phase25.complete]`: one block per route,
  each with its own log lines and absent-service branches.
- They are now 33 rows in `crates/sex-pdx/src/boot_routes.rs` (`EARLY` before device
  leases, `LATE` after) and one loop, `grant_routes`, in `init.rs`.
- `crates/sex-pdx/tests/boot_routes.rs` pins the lines a full boot logs, transcribed
  from the old code at master bd160b7b, line for line.
- Kernel: 33,417 to 32,840 formatted code lines. Budget lowered to 33,500.

What differs, on purpose:
- A route left out because a service is absent logs one uniform line
  (`... ok=0 optional=1 reason=absent]`) instead of a hand-written reason per route. No
  gate reads those lines. Most of those branches could not run anyway: BOOT stops later
  when Display, Shell, SilkBar, Linen, Bell, Files, Net, sext or the Browser is missing.
- Collision stops share one name, `BOOT_ROUTE_SLOT_OCCUPIED` (were
  `SHELL_READY_INPUT_SLOT_COLLISION` and `BOOT_QUIL_SHELL_SLOT_OCCUPIED`).

Source checks moved with it: `tests/shell_ready_protocol.rs`,
`scripts/display_ready_protocol_gate.sh`, `spec/uiir.sexspec` (anchor),
`scripts/tests/test_host_source_wiring.py`, one self-wait pin for `init.rs`.

x17: BOOT-facing, so it is proven on the x17 before merge.
