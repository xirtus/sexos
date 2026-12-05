# Save/Open picker opcodes moved off the fullscreen request (2026-12-05)

Root cause of x17 v331-v337 "Save As shows no Loom box": the x17 tree (Image 66 RTX
integration) added `sex_pdx::fullscreen::OP_REQUEST = 0x10c`, the same number as
`file_chooser::OP_PICKER_SHOW`. Shell's `fullscreen::request` runs before `picker_glue::receive`
in the message chain, saw a request from a program it did not consider fullscreen-capable and
returned "handled", so every picker request vanished without a record. Master has no
fullscreen.rs yet, which is why QEMU gates (Jot) passed.

ABI change: OP_PICKER_SHOW 0x10C -> 0x1A0, OP_PICKER_DONE 0x10D -> 0x1A1 (app -> Shell, no
reply; only sex_app::files::pick and Shell's picker_glue use them). Every program built with
sex_app must come from the same image (stale /bin copies keep the old numbers).
Guard: scripts/tests/test_picker_opcodes_unique.py fails when any sex-pdx `OP_*`/u64 const
reuses a picker number. Shell now records `[shell.picker.recv]` for each picker message.
