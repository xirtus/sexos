# Ruffle stage 5a: Kaleidoscope's right-click menu is the system's

Thread "Add right-click menus everywhere", after 2026-12-05-ruffle-documents-spindle.md.

## What changed
- Kaleidoscope (`apps/web`) shows its browser menu through Ruffle, in its Tangerine.
  This covers right click on the page, the tab strip, the bookmarks bar and the side
  strip, and the toolbar ⋮.
- On a link: Open Link in New Tab, Open Link in Private Tab, Copy Link Address.
- On a picture: Open Image in New Tab, Copy Image Address.
- Then the page rows: Back, Forward, Reload, New Tab, Bookmark, Bookmarks Bar, Copy
  URL, Edit Address, Shields for this site, and the Vegavis agent toggle. Rows have
  icons and the browser's real Ctrl keys.
- Link and picture addresses are resolved against the page URL. `javascript:` links
  get no link rows.
- A page that handles `contextmenu` itself (`kept`) still gets no browser menu, as
  before.
- Receipts: `[web.menu] shown= rows=`, `chose=`, `dismissed=1`, `refused=1`. When the
  Shell refuses, the in-window menu is the fallback.

## Proof
- `program_web_pointer_gate.py`: the right click that the page does not take shows
  the system menu, and Esc closes it before the wheel step.

## Still to do (stage 5b)
- Title bars: the S1 window menu (Display's window_menu) and the old Ctrl+right
  WindowContext menu should become one Ruffle window menu with Tile Left/Right added.
  window_decorations_gate, glass_panels_gate and window_groups_gate read the old menu's
  geometry and must move with it.
- Tray item menus, Polyamour, and sex-egui's text edit.
