# Spindle runs system commands through Whorl (2026-11-29)

Andreas: every command of the old system console must work in the new terminal, and the
console stays as the recovery console (Whorl). Spindle has no system rights of its own,
so it hands such lines to Whorl, which runs them with its rights.

Protocol (`sex_pdx::console_relay`, ops 23-27, Shell op 0x5F):
- Spindle (holds `+launch`) sends `CONSOLE_ASK` with the line for its pane's slot, then
  `OP_CONSOLE_WAKE` to Shell. Files keeps one desk: one line at a time (`PENDING` for
  another window meanwhile; a line nobody collected for `DESK_STALE_MS` is dropped).
- Shell passes the wake to Whorl only from a program run (it grants nothing; Files
  decides who may ask).
- Whorl (`apps/spindle/src/desk.rs`) takes the line with `DESK_NEXT` when its Files
  turn is free, runs it through `dispatch` as if typed (shown as `spindle> LINE`),
  sends the scrollback lines it printed with `DESK_OUT`, and `DESK_DONE` (0, or 127 for
  an unknown command) once it printed nothing for 1.5 s and nothing it started is busy
  (fetch, update, pkg, Files), at most 10 minutes. Long-lived work (`tether`'s link) goes
  on in Whorl.
- Spindle polls `CONSOLE_TAKE` and prints the output; `[term.whorl.ask]`,
  `[term.whorl.done]`, `[files.desk.*]`, `[whorl.desk.*]` on serial.

Which lines go: `tether`, `update`, `install`, `pkg`, `graft` always; `fetch` with
arguments (bare `fetch` is the splash); `whorl LINE` for anything; and any word in
Whorl's command table (`apps/spindle/src/complete.rs`, shared by path) that Qlue does
not have. The fake `update`/`install`/`remove` progress screens are gone.

`tether` vs the Tether app (Andreas): in Spindle, `tether` is always Whorl's text
tether, never `/bin/tether`. The Tether app is started as `tether-gui` (the file stays
`/bin/tether`, so the desktop's launcher, Spotlight and Files' system-Tether checks are
unchanged). The routing is `spindle_shell::system::route`, tested in
crates/spindle-shell/tests/system_route.rs. The fake bars `update`/`install`/`remove`
modes are deleted.
