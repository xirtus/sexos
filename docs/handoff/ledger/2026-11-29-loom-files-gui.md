# 2026-11-29 Loom: Finder/Dolphin-style file manager

Andreas: "linen still looks really primitive not like gui yet ... I was expecting more like mac os / kde plasma".

## What changed
- `apps/files/src/look.rs` (new): Noir painter. It draws the toolbar (back, forward, up, a breadcrumb path bar, an Icons/Details/Columns switch, preview, search, more), a sidebar with the lips mark and Favorites/Locations, the Details view with sortable headers, the Icons grid with thumbnails, Columns, a preview panel, a status bar with job progress, sheets, banners and context menus.
- `apps/files/src/gui.rs` (new): mouse-first controller. Click, Ctrl/Shift multi-select, double-click to open, right-click menus, drag out and drop into a folder or place, wheel scroll, and back/forward history. Dolphin keys: Alt+Left/Right/Up/Home, Alt+., Alt+Return, Ctrl+L, Ctrl+Shift+N, Ctrl+A, F9, F10, type-ahead. Text fields edit like KDE line edits. The view, sidebar, preview, hidden-file and sort choices persist in Files' `look` file.
- Every existing key shortcut is kept, and the menus and buttons synthesize them, so the old gates still drive Files.
- Dotfiles are hidden by default (Alt+. shows them).
- Jobs now report a label ("Copying X 12 MB of 40 MB, 9 MB/s ETA 3s") instead of an ASCII bar.
- Silk-shell `boot_windows.rs`: on real machines, when the minimized Linen boot window is restored, the Shell minimizes it again and focuses or starts Loom, so the Files icon opens the real file manager. It logs `[shell.linen.loom]`. VMs are unchanged.
- Files gates now wait for `[display.app.pixels]` (pixel window), not `[display.text.committed]`.

## Follow-ups
- Dolphin defaults that collide with existing Files shortcuts (Ctrl+H hidden, Ctrl+1/2/3 views, Backspace = back) still need a remap.

## Scroll Lock stays the Shell's
Loom asks for `DESKTOP_KEYS` (to get F2, F5, F9 and F10), which also handed it Scroll Lock. That broke "summon Spindle" while Files had focus, and the voyeur gate timed out on `ToggleSpindle`. Scroll Lock is now kept by the Shell for every program, like F11 (`servers/silk-shell/src/main.rs`; documented in `sex_pdx::app_key`). No program used Scroll Lock.
ABI note: `DESKTOP_KEYS` no longer carries Scroll Lock (spec/abi_inputs.sha256 re-pinned).

## FUNCTION_KEYS (ABI addition)
`DESKTOP_KEYS` also handed Loom Tab, which broke Shell focus traversal (Tab / AccessFocusNext) over Files in files_home_gate. New `sex_pdx::app_key::FUNCTION_KEYS = 4`: only F1-F10 and F12 reach the program, and Tab, backtick, Insert and Scroll Lock stay Shell's. Loom asks for `FUNCTION_KEYS`. Spindle and the other terminal-like programs keep `DESKTOP_KEYS`.
