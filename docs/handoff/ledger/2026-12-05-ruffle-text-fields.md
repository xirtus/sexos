# Ruffle stage 2: text fields use the system's right-click menu

Thread "Add right-click menus everywhere", follows 2026-12-05-ruffle-context-menu.md.

## What changed
- `sex_app::RichTextInput` (Tether's chat field, Patchwork's repository form):
  right click, Ctrl+click, the Menu key and Shift+F10 open the field's menu through
  Ruffle. Misspelled words get a "Spelling" header with the suggestions (bold),
  Ignore Word and Learn Spelling, then Cut, Copy, Paste and Select All with icons and
  KDE keys (Ctrl+X/C/V/A). Programs pass `Event::Menu` to `RichTextInput::handle_menu`.
  The Menu key anchors the menu at the caret. When the Shell refuses or has no Ruffle,
  the old in-window popup is the fallback.
- Weft (`crates/weft`): every context menu goes to Ruffle on SexOS. That covers
  text fields (Undo, Redo, Cut, Copy, Paste, Select All), `set_context_menu`
  menus, tab strip menus and `popup_menu`. `Ui::set_native_menus`,
  `take_native_menu`, `native_chosen`, `native_dismissed` and `native_refused` are
  platform-neutral. `weft::sexos::App` turns them into `sex_pdx::ruffle` menus in
  the app's accent colour. Submenus flatten with their parent row, and icons map by
  name (`ruffle::icon::by_name`). Fields' editing rows now show their keys in both
  the system menu and the in-window one.
- Receipts: `[weft.menu] shown= rows= x= y=`, `chose= command=`, `dismissed=1`,
  `refused=1`.

## Proof
- `cargo test -p weft` (new `context_menus_go_to_the_system_menu_when_asked`),
  `cargo test -p sex-pdx --test ruffle`.
- QEMU: `scripts/program_weft_gate.py` now opens Abacus's expression field menu by
  the Menu key, chooses Select All by keys, types over it, then opens the menu by
  right click and closes it with Esc.

## Not yet
- Weft fields have no spelling rows: sex-spell's lexicon would add hundreds of KB to
  every Weft program. They get spelling when the language-pack dictionaries become
  a shared service.
- Jot, Quil, Kaleidoscope's address bar and other per-app fields come with their
  apps' stages (S3 to S5).
