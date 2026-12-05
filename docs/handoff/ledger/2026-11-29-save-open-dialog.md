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

## Shared document helper and apps (same PR)
- `sex_app::doc`: KDE shortcuts (`command`: Ctrl+N/O/S, Ctrl+Shift+S, Ctrl+W/Q), `save_target` / `save_as_target` / `open_target` through Loom, `decline_close`, the unsaved-changes question (KDE wording: Discard, Cancel, Save; Enter saves, Esc cancels, D discards).
- `sex_office::dialog`: the question card (dimmed window, title, wrapped message, buttons, accent default), with hit-testing.
- Assuit, Spreadeagle, Gestalt, Vellum: Ctrl+Shift+S Save As and Ctrl+O Open through Loom; closing or opening with unsaved changes asks Save / Discard / Cancel (Shell's close declined once). Ctrl+S on a Loom file in a format the app only reads goes to Save As. Kept-changes (recovery) copies of Loom files live in the app's own folder (`recovered_<path>.docx|xlsx`), since only the chosen file itself is granted. Gestalt exports of Loom files go to its own folder for the same reason.
- Assuit's paragraph-style list moves from Ctrl+Shift+S to Ctrl+Shift+Y (gate updated); Ctrl+Shift+E stays a copy in Assuit's own folder.
- Batik: Save (Ctrl+S, was Export PNG), Save As (Ctrl+Shift+S), Open (Ctrl+O); the name's extension picks png/jpg/webp/psd/ora (ora default, keeps layers).
- Crush (contacts, autosaving): Ctrl+O imports and Ctrl+Shift+S exports a vCard through Loom; Ctrl+S stays Sync.
- Jot already had Save As/Open through the picker; its hint now says Loom. Quil's picker calls are on master; its GUI is #901.

## Not yet
- Batik has no dirty tracking, so no unsaved prompt yet. Polyamour and Moan Studio are owned by their threads (they get `sex_app::doc` + Loom). Splicy Studio, Calendar, Qupid have no document save.

## Follow-up: the dialog no longer resizes the program asking

Andreas saw Moan go from full screen to a quarter of the screen when Save As opened. The tiling
made room for Loom's new window. Now Shell floats Loom centred (70% of the work area) while it
answers a question, then retiles, so the asker keeps the whole screen. A Loom that was tiled
before goes back under the tiling when the question ends. A Loom started only for the question
is put away first, so it never flashes into the tiling. Log: `[shell.picker.float] frame= was_floating=`.
