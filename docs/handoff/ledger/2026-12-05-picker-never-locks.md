# Save/Open picker: never locks the asking program; records each step (2026-12-05)

x17 v331: Assuit's first Ctrl+S on a new document showed no Loom box, logged no picker line,
and Assuit took no more keys (waiting in `sex_app::files::pick` for an answer that never came).
- `sex_app::files::pick`: Esc in the asking window cancels the wait (the window only has the
  keys when no dialog came up). Records `[files.pick.client] stage=asked|shell-told|esc|done|refused`
  with ticket, target/task and Shell's call result, so the next x17 run shows where it stops.
- Shell `picker_glue`: records `[shell.picker.ignored] why=not-self|no-window` instead of
  dropping a request silently.
- Assuit: shows "Choose where to save in Loom (Esc cancels)" before asking; `[assuit.save-as.ask]`.
Root cause still open until the x17 records come back.

## Follow-up: the stage shows on screen
x17 v332: `hw assuit` found nothing. `hw` reads the log's first 256 KiB and its newest 64 KiB,
so later app lines roll out within seconds on a busy boot. `sex_app::files::last_pick()` now
names how far the last pick got (Files refused / Files asked / Shell told + Shell's reply /
cancelled with Esc / answered), and Assuit shows it: "Save As cancelled (Shell told, Shell=ok 0)".

## Follow-up: Shell says why Loom did not come up
x17 v333: Assuit's Save As reached Shell (call ok) but no Loom window appeared within 5 s.
Shell now puts a System notice on screen for each way that can happen: the asker not matched
(task / no window), no program named loom, Loom could not be started within 5 s (names the busy
reason: reading another program, helper starting, restart, launch waiting, no free program row,
store refused), or Loom was started but no window came up in 8 s. Records `[shell.picker.start]`,
`[shell.picker.start.failed] why=`, `[shell.picker.window] up=`.
