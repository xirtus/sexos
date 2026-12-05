# 2026-12-04: Spindle keeps one line editor, with KDE keys

The megawave port (#1052) brought a line editor into Spindle's Term (kill ring,
undo/redo, vi mode, spindle.rc, multi-line commands). #957 had built another
one, and its KDE keys passed on the x17 in image v321. Term now uses only the
megawave editor (`spindle_shell::editor`), with #957's keys on top of it:

- Ctrl+C copies when something is selected and stops the program otherwise.
  Ctrl+X cuts the command-line selection, Ctrl+V pastes from the system
  clipboard, Ctrl+W closes the tab and Ctrl+T opens one. A full-screen program
  keeps Ctrl+V and Ctrl+W; Ctrl+Shift+C/V/W still work there.
- Ctrl+W no longer deletes a word. That is Ctrl+Backspace now, and Ctrl+Delete
  deletes the word after the cursor. Ctrl+Left/Right move a word at a time.
- Shift+arrows (Ctrl+Shift by words) select on the command line. Delete or
  Backspace removes the selection, and typing or pasting replaces it.
- Ctrl+Shift+Z redoes. Pane zoom moves to Ctrl+Shift+Enter. Character swap
  moves from Ctrl+T to Alt+T.

Not carried over from #957: its own `abbr` command and the "unfinished line"
hint. The megawave editor has abbreviations through spindle.rc and continues an
unfinished line onto the next row. Alt+Enter inserts a newline there.
