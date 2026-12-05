# Ruffle stage 4: Jot, Quil and Spindle use the system's right-click menu

Thread "Add right-click menus everywhere", after 2026-12-05-ruffle-loom.md.

## What changed
- Jot: the text menu goes through Ruffle, in Jot's Rose. Spelling fixes come first, in
  bold under a "Spelling" header, then Cut, Copy and Paste (Cut and Copy only with a
  selection), then Select All. The Menu key and Shift+F10 open it at the caret.
  Receipts `[jot.menu] shown= rows= keyboard=`, `chose=`, `dismissed=1`, `refused=1`.
  The in-window popup is the fallback.
- Quil: every Quil menu goes through Ruffle in Quil's Gold: the editor's Cut, Copy,
  Paste, Select All, Toggle Comment and so on, the tab menu, the keys menu and the
  ☰ menu. `quil_ui::App` gets `native_menus`, `take_native_menu`, `native_chosen`,
  `native_dismissed`, `native_refused` and `edit_menu_at_cursor`. Quil records where
  it drew the caret, so the Menu key opens the menu there. Receipts `[quil.menu] ...`.
- Spindle (`apps/term`): right click in a pane, or the Menu key or Shift+F10, opens
  Konsole's kind of menu in Spindle's Oak: Copy, Paste, Find…, Select by Hints, New
  Tab, Split Side by Side, Split Top and Bottom, Zoom/Unzoom Pane, Close Pane, and a
  Text Size submenu. Each row runs its own key chord, so a row does exactly what
  its keys do. Receipts `[term.menu] shown= rows= keyboard=`, `chose= code=`,
  `dismissed=1`.

## Note
- Under a layout with Compose on the Menu key (German, for example), the Shell keeps
  the Menu key for Compose, so programs never get it. Shift+F10 still opens menus.

## Proof
- `cargo test -p quil-ui`. `program_term_gate.py` now makes its first split from the
  pane menu: the Menu key, then S, S and Enter.
