# 2026-11-29: Spindle line editor (stage 2 of the Spindle makeover)

Plan: docs/handoff/SPINDLE_MAKEOVER_PLAN_2026_11_28.md (S5, S7, S10).

## crates/spindle-shell/src/editor.rs (no_std, tests/editor.rs)
- `KillRing`: kills join while consecutive (front for Ctrl+U/W, back for Ctrl+K/Alt+D),
  16 kept; `yank`, `yank_pop` cycles the one just yanked.
- `Undo`: snapshots before each change; typing a run of non-space characters is one step;
  `moved()` after a cursor move starts a new step; redo cleared on a new edit.
- `expand_abbr`: fish abbreviations in command position (start, after `|` `;` `&&` `(`),
  never inside quotes.
- `unfinished`: open quote / bracket / list / record, or a trailing `|`.
- `transpose`: Ctrl+T, char-boundary safe.

## apps/term
- Ctrl+K / Ctrl+U / Ctrl+W / Alt+D / Alt+Backspace cut into the ring; Ctrl+Y pastes the
  newest cut, Alt+Y swaps it for older ones. Ctrl+Z or Ctrl+/ undo, Alt+/ redo. Ctrl+T.
- Enter on an unfinished line keeps editing and says why under the line; Alt+Enter runs it.
- `abbr` lists; `abbr gs git status` saves `abbr.gs = git status` in spindle.conf; `abbr -e gs`
  erases. spindle.conf key `abbr.NAME` (spindle-panes Config::abbrs). Expands on Space/Enter.

No ABI or kernel change.
