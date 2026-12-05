# Tether's hands: agents type, click and take screenshots over the tether

2026-12-05. An agent on the tethered computer can now press keys and chords, type
text, move and click the pointer, drag and scroll in any app on the x17 or the TUF
A14, and pull screenshots, so app checks run with nobody at the keyboard (Andreas,
2026-12-05: "build that into tether", "so you can work 100% automated").

- Spindle (behind Whorl and the `tether` script): `silk key CHORD...` (`ctrl+t f7
  super+enter`, `down alt` / `up alt` to hold), `silk type TEXT` (US keys, `\n`,
  `\t`), `silk point X Y`, `silk click [X Y] [left|right|middle] [double]`,
  `silk drag X1 Y1 X2 Y2`, `silk button B down|up`, `silk scroll N`. One line can
  make several requests; they go one by one as the Shell answers, and only the
  last `ok` or the first `error` is printed.
- Who may: the Shell takes these only from the Spindle run holding its hands grant
  (or a run started attached to it). Spindle asks for the grant while its tether is
  live (Full Control: the person started it, every line shows as `remote> ...`)
  and gives it back when the tether ends. `tether input off|on` (typed at the
  machine; the tether and the Tether app's console may not send `tether input on`)
  turns it off and back on.
- While the grant is held the Shell keeps a red `TH` item in the panel (tooltip:
  "Tether can type and click here") and a notice says when it starts and ends.
  Never while the screen is locked; locking it (Super+Escape) ends the grant for
  that Spindle until the person types `tether input on`.
- Path: Shell -> Input `OP_REMOTE_INPUT` (only the Shell may send it) -> Input
  queues USB keyboard snapshots and tablet/button/wheel words behind the real
  devices' input in arrival order -> ordinary `OP_HID_EVENT`s, so shortcuts, the
  keyboard layout, focus and the lock screen apply as for real keys. Pointer moves
  go in steps of at most a fifth of the screen (the Shell drops a single jump into a
  corner as a bad tablet report). Whatever the tether holds is let go when the grant
  ends. Typed keys are paced at one report per 12 ms (about 40 characters a
  second; a burst dropped characters in Assuit on v330). Logs: `[shell.remote_input.*]`, `[sexinput.remote.*]` (text is not logged).
- Mac: `scripts/tether_host.py keys ctrl+t f7`, `type TEXT --enter`, `click X Y
  [--button right] [--double]`, `point`, `drag`, `scroll N`, `shot out.png`
  (Spindle's `capture`, then `pull`). Each waits for the answer and exits 0 ok,
  1 refused, 2 no tether.

ABI (named): new `sex_pdx::remote_input` (`OP_REMOTE_INPUT = 0x50F7`, Shell ->
Input, events Keys/Text/Abs/Button/Wheel/Release); `sex_pdx::silk_ctl` request
kinds 11-16 (Drive, Keys, Text, Point, Button, Scroll; Text carries its length in
bits 24-31 of word 0). No syscalls, no kernel change.

Host tests: tests/remote_input.rs (in service_custody_host_gate.sh),
tests/console_remote.rs, scripts/tests/test_tether_host.py. x17 proof owed: focus
Assuit, `keys ctrl+t` and `keys f7` act, `type` lands text, `click` focuses a window,
`shot` pulls a PNG, and locking the screen removes TH and refuses further keys.

Not yet: the Tether GUI app's `input_inject` RPC still answers `not_yet_wired` (its
console lines can run `silk ...`, but the hands follow Spindle's own tether).
Text uses US key positions; a person on another layout gets that layout's letters.
