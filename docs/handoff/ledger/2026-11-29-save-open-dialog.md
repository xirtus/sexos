# 2026-11-29 Save and Open bring up Loom as the dialog

Andreas: Moan Studio can't save; "what about quil and others like that they all will need that". On the x17, Save As logged only `[files.pick.asked]` and nothing else.

## Root cause
The picker portal worked end to end (`sex_app::files::pick` -> Files `PICK` -> Loom `files::questions` / `files::answer`), but only when the person had already opened Loom from Spindle (`files`, which hands it `@/`). Nothing brought Loom up when a program asked, and Loom started by Shell (launcher, bar, Linen) got no arguments, so it could not answer. Every Save As and Open in Quil, Jot, Moan, Peek, Shuttle, Drag, Crossdress and Aftercare waited forever.

## What changed
- `sex_pdx::file_chooser`: `OP_PICKER_SHOW` (0x10C) and `OP_PICKER_DONE` (0x10D), app -> Shell, args target/task/mode, no reply. New Shell opcodes (ABI addition; file not ABI-pinned).
- `sex_app::files::pick` sends SHOW after `PICK` and DONE once it has the answer or a cancel. No program changes needed.
- `servers/silk-shell/src/picker_glue.rs`: SHOW focuses the running Loom or starts it (retrying for 5 s while Shell is busy reading another program); DONE focuses the asking window again and minimizes a Loom Shell started only for the question. Logs `[shell.picker.show]` / `[shell.picker.done]`.
- `servers/sexfiles` bind: system `/bin/loom` started with no arguments looks after everything (`@/`), as Spindle's `files` gives it. Logs `[files.loom.whole]`. Loom started with a folder keeps just that folder.
- Loom: a Save question opens the Save As name sheet at once with the program's suggestion; Esc on that sheet cancels the question (file-dialog behaviour). The two hunks also apply cleanly on top of #900.
- `scripts/files_save_picker_gate.py` checks the two Shell lines.

## Next
Shared document helper (KDE Ctrl+N/O/S/Shift+S, dirty flag, unsaved-changes close prompt) and wiring Assuit, Spreadeagle, Gestalt, Vellum, Batik, Crush onto the picker.
