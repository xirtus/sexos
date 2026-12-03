# Lock screen: the pointer still moves

x17 test 54 (Andreas): "trackpad doesnt work at all when lock screen enabled but it works".
`lock::input` ate every non-key event while locked, so the cursor froze where it was.

- `servers/silk-shell/src/lock.rs`: while locked, EV_REL/EV_ABS still move the pointer
  (`apply_rel_pointer` / `process_abs_tablet`, which send the cursor to Display; the
  cursor is drawn above the lock surface). Clicks and the wheel still reach nothing.
  `input` now takes the whole arg0 (deltas were cut to a u8). First move per lock logs
  `[shell.lock.pointer] x= y=`.
- `servers/silk-shell/src/main.rs`: `OP_USB_MOUSE_REPORT` is dropped while locked. Its
  buttons ran click hit-tests against the windows under the lock surface.
- `scripts/lock_screen_gate.py`: while locked, moves the tablet and waits for
  `[shell.lock.pointer]`, then clicks and checks that nothing unlocked or was clicked.

## Gate fix
`scripts/power_acpi_gate.py` picks the palette row by its command (`Command::Restart`), not its label, so it must still say `'Restart'`; the label is "Reboot".
