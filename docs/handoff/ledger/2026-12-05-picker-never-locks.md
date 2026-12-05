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
