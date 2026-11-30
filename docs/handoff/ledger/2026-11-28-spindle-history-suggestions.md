# 2026-11-28: Spindle history that survives restarts, fish-ranked suggestions, atuin-style search

Stage 1 of docs/handoff/SPINDLE_MAKEOVER_PLAN_2026_11_28.md (features S1-S4).

## crates/spindle-shell/src/history.rs (no_std, host tests in tests/history.rs)
- `History`: entries with command, folder, exit, duration, civil start time, pane session.
- File format: one tab-separated record a line (`started_ms duration_ms exit session cwd
  command`), escapes for tab/newline/CR/backslash, unparseable lines skipped (a torn last
  line costs one entry). `push` returns the line to append; `wants_compaction` once the
  file holds a quarter more than `max`, then the terminal rewrites it (`encode_all`).
- `suggest(line, cwd)`: newest success in this folder, else newest success anywhere,
  else newest run; exit 127 (not found) is never suggested.
- `search(query, Filter::{All,Folder,Session}, ...)`: fuzzy (shell_ui's scorer), one hit
  per command with its run count. `stats(n)`: by first word, runs and failures.
- `format_search`: the Ctrl+R drawer with the filter, a green/rose exit dot, run count,
  duration and age per hit. `human_duration`, `human_age`.

## apps/term
- One store for the window, loaded from `spindle.history` (Files, next to spindle.conf)
  on first use; `[spindle.history.loaded] entries=N` on serial. Every pane appends to it
  when its prompt comes back (`finish_running`), so every pane and later window sees it.
- New panes start their Up/Down history with the newest 500 commands of every session.
- Ghost text: history's `suggest` first, completion second.
- Ctrl+R opens with the typed line as the query; Ctrl+R again cycles all / this folder /
  this pane; Up/Down move; Enter, Tab or Right take the hit.
- `history` lists the newest 100 with exit dot, age and duration; `history stats`.
- A command typed with a leading space stays out of the history (bash/zsh ignorespace).
- The prompt header shows real durations (programs included) as `1.2s`, `3m 04s`.
- "No such command or program" now leaves exit 127 (was -2 for natives, unset for wasm).

No ABI, op number or kernel change.
