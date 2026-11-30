# 2026-11-30: Spindle keys follow KDE (Andreas, on test 57)

Andreas expected KDE keys in Spindle: Ctrl+W closes, Delete on a selected word deletes
it, Ctrl+C copies the selection, and Ctrl+V pastes. Like Windows Terminal and Warp,
Spindle now handles Ctrl+C by what is on screen.

## apps/term
- **Ctrl+C** copies when something is selected, then lets go of the selection. With
  nothing selected it stops the program, as before, so a second Ctrl+C interrupts.
- **Ctrl+V** pastes from the system clipboard (`sex_app::clipboard`, shared with every
  program). Spindle's own selection is the fallback, and the middle button still pastes
  it.
- **Ctrl+X** cuts the selected part of the command line.
- **Ctrl+Shift+C/V** keep working.
- **Ctrl+W** closes the tab, and the window closes with its last tab. Ctrl+Shift+W still
  closes one pane.
- **Ctrl+T** opens a tab.
- A full-screen program on the alternate screen (an editor, a pager) keeps Ctrl+V and
  Ctrl+W for itself.
- **Selecting on the command line:**
  - Shift+Left/Right/Home/End select.
  - Ctrl+Shift+Left/Right select by word when there is no pane to move focus to.
  - A mouse selection over the command line counts too.
  - Delete or Backspace removes the selection, typing replaces it, and pasting replaces it.
- **Word editing:**
  - Ctrl+Backspace and Ctrl+Delete delete a word (into the kill ring).
  - Ctrl+Left/Right move a word.
  - Alt+Backspace and Alt+D still work.
- **Undo and redo:** Ctrl+Z undoes and Ctrl+Shift+Z redoes (Alt+/ also redoes). Pane
  zoom moved from Ctrl+Shift+Z to Ctrl+Shift+Enter.
- **Alt+T** now does what Ctrl+T used to: swap the two characters at the cursor.

## Not in Spindle's hands
Super chords belong to the desktop (`servers/silk-shell/src/wm.rs`): Super+V is
clipboard history, Super+W the overview, and Super+Ctrl+W closes a window. Spindle never
sees them, so it has no Super+C/V/W of its own.

No ABI or kernel change.
