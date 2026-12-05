# Ruffle stage 3: Loom's file and folder menus are the system's menu

Thread "Add right-click menus everywhere", after 2026-12-05-ruffle-text-fields.md.

## What changed
- Loom (`apps/files`) opens its right-click menus through Ruffle. A file or folder
  gets Open (bold, the default), Open With…, Cut, Copy, Paste, Rename…, Compress to
  Zip or Extract Here, Tags…, a Rating submenu, Properties, Move to Trash and Delete
  Permanently (both red). The folder background gets New Folder…, Paste, Select All,
  Show Hidden Files, Reload, Undo, a View As submenu (radio rows), Find…, Rename
  All…, Find Duplicates, Disk Usage, Compare With…, Disks, Network Places, Eject and
  Empty Trash where they apply. Rows have icons and the KDE keys.
- The Menu key and Shift+F10 open the menu of the item under the cursor, or of the
  folder when it is empty. F10 alone still makes a new folder.
- The menu is drawn in Loom's own colour. When the Shell refuses it, the in-window
  menu is the fallback.
- Receipts: `[files.app.menu] shown= kind=item|folder rows= keyboard=`,
  `chose= cmd=`, `dismissed=1`, `refused=1`.

## Proof
- `scripts/files_loom_gate.py` step 5b: the Menu key opens a file's menu, then the
  keys R, R, Right and Enter choose Rating > 5 Stars, which Loom saves.
