# Menu key opens context menus where AltGr composes

The Menu key was Compose on every layout, so the Shell kept it and programs never
saw it: Ruffle's Menu-key menus (Weft fields, Loom, Jot, Quil, Spindle) never opened.

Now (sex-keymap `Keyboard::observe`): on layouts with no AltGr level (US and the
like) AltGr is Compose, as before, and the Menu key stays a key of its own, which
opens the focused program's context menu (KDE's default). Layouts that use AltGr
(DE, FR, ...) keep Compose on the Menu key; there Shift+F10 opens context menus.

Proof: crates/sex-keymap/tests/layouts.rs (US Menu is not a modifier, DE compose
unchanged); program_weft_gate, files_loom_gate and program_term_gate press Menu
under US; keyboard_layout_gate still composes with Menu under DE.

Gates: QEMU's `menu` qcode is Linux KEY_MENU, not the PC Menu (Application)
key; that key is qcode `compose` (set-1 E0 5D, USB usage 0x65). The gates now
press `compose`.
