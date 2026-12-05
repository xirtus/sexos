# Save/Open: one question opens one Loom box (2026-12-05)

x17 v344: one Ctrl+Shift+S in Assuit showed a Save As box in TWO Loom windows (both hold
`@/`, both list Files' questions). One saved; cancelling the other said
"Couldn't answer: not found".
- Files (`PICKS`): the first picker run that lists a question keeps it (`shown_to`); other
  runs no longer see it, unless that run has gone (its row unbound). Record `[files.pick.shown]`.
- Loom: an answer refused with NOT_FOUND (answered elsewhere, or the program gave up) now says
  "PROGRAM no longer needs an answer." instead of an error.
Open question for later: Shell started a second Loom although one was running; picker_glue finds
Loom by the program name Files reports for the row (`program_notify::name`), which may lag or
differ for a Loom started from Spindle.
