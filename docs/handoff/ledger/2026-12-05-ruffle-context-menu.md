# Ruffle: one right-click menu for all of SexOS (stage 1)

2026-12-05. Andreas noticed SexOS lacks the right-click menus other systems have.
The survey found right-clicks (and the two-finger tap on the touchpad) already
reach programs, but about eight apps and toolkits each drew their own menu inside
their own window (Loom, Kaleidoscope, Jot, quil-ui, Polyamour, Weft, the sex_app
text field, the egui text box), cut off at the window's edge and all different,
while most text fields, Spindle, the document apps and the tray had none.

Stage 1 adds **Ruffle**, the one context menu, and moves the desktop's menu onto it.

- `sex_pdx::ruffle` (no heap, host-tested in `crates/sex-pdx/tests/ruffle.rs`): the
  menu model (rows with label, shortcut hint, line icon, check/radio, colour swatch,
  danger, default, separators, headers, submenus two levels deep), the wire
  (`OP_RUFFLE` 0x306 program -> Shell, `OP_RUFFLE_EVENT` 0x307 Shell -> program,
  `OP_RUFFLE_VIEW` 0x309 Shell -> Display; text in 16-byte pieces, checked by hash),
  `Geometry` (placement: right of the pointer or flipped left/up at the screen edge,
  below the SilkBar, submenus to the side), `Nav` (arrows, Home/End, Enter/Space,
  Esc, Left/Right for submenus, first letters, pointer hover, press, and
  press-drag-release).
- Display (`servers/sexdisplay/src/ruffle.rs`): draws the open panels above every
  other popup: frosted glass with rounded corners, a soft shadow, a hairline rim,
  icons from the SexOS line set, the lit row as a rounded pill in the owner's accent
  colour, hints on the right, chevrons for submenus, labels cut with an ellipsis.
  New frost panels `ruffle`, `ruffle_sub`, `ruffle_sub2`.
- Shell (`servers/silk-shell/src/ruffle_glue.rs`): keeps the one open menu, takes a
  program's menu only from the program whose window is focused or under the pointer
  right after a click or key in it (`[shell.ruffle.reject] reason=not_used`
  otherwise), converts its anchor to screen pixels, follows pointer and keys, and
  tells the program `Chosen`, `Dismissed` or `Refused`. Opening one closes SilkBar
  dropdowns, tray menus and the window menu. The Menu key and Shift+F10 open the
  desktop menu when no window has focus; with a program focused, Shift+F10 reaches
  it as the Menu key (0x5D) so it opens its own menu at the caret.
- The desktop's right-click menu is now a Ruffle menu: New Spindle Window, Open Loom,
  Open Kaleidoscope, Search…, Graft Apps…, Refresh Desktop, Display Settings…,
  System Settings…, About SexOS, Lock Screen ("Open Tailor AI" is gone).
- `sex_app::menu` (`show`, `close`) and `sex_app::Event::Menu(ruffle::Event)`; every
  program's event match now names the new variant (no behaviour change there yet).

Serial records: `[shell.ruffle] open=1|0 ...`, `[shell.ruffle.told] ...`,
`[shell.ruffle.reject] ...`, `[display.ruffle] shown=1|0 ...`,
`[display.ruffle.draw] ...`.

Next stages: S2 text fields (Cut/Copy/Paste/Select All, spelling suggestions); S3
Loom files and folders; S4 Weft programs, the document apps and Spindle; S5
Kaleidoscope links and images, tray items, title bars (one window menu instead of
two), Polyamour and egui programs; menu labels from `sex-l10n` catalogues.

## Fix: Display's restart page budget (2026-12-05)
- The kernel copies every writable page of a restartable service (`service_restart`,
  MAX_PAGES 2048). Display was already at 2042 before Ruffle. Ruffle's statics added
  about 35 KB: an icon cache, a corner buffer and a second copy of the menu. Display
  went over the limit and BOOT panicked (`SERVICE_RESTART_PAGES`, CI "Proof builds
  (denim)").
- Ruffle in Display now keeps only the receiver's own menu. Icons and corners are
  drawn from stack buffers. Its writable growth over master is about 7 KB (2 pages).
- Display is 4 pages from the limit, so the next Display feature with statics will hit
  it. Raising MAX_PAGES (a one-line kernel change that re-pins check_self_wait.py's
  reviewed hash of service_restart.rs) needs the kernel owners' review.
