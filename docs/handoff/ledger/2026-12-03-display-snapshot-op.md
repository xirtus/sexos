# Display drops the Shell's window snapshot quietly

The Shell sends Display `OP_DISPLAY_SET_SNAPSHOT` (0x15) from `emit_snapshot()` on every key and
focus change. Display has no handler (it places windows from surface messages), so each one
logged `[pdx.opcode.unknown] display type_id=0x15 caller=3`: one serial line per key.

Display now drops 0x15 from the Shell without logging. Touches only Display so it can't conflict
with the Shell split (#954). Follow-up once #954 lands: stop sending 0x15 from the Shell
(`emit_snapshot`) and remove this arm, which also saves the call per key.
