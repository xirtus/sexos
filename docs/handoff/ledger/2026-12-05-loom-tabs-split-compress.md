# Loom: folder tabs, split view, Compress dialog (Codex #820 features, re-done on the GUI Loom)

Codex's #820 gave the old text Loom tabs, a split list, a format picker and session
restore. Master's Loom is the Finder/Dolphin-style GUI, so those features were written
again for it instead of merged:

- Folder tabs (apps/files/src/tabs.rs), Dolphin's keys: Ctrl+T new tab, Ctrl+W close,
  Ctrl+Shift+T reopen the last closed, Ctrl+PageUp/PageDown and Alt+1..9 switch, middle
  click on a folder opens it in a tab behind. Tab strip with close buttons and "+"
  (look.rs `tab_strip`). Each tab keeps its folder, Back/Forward, selection, cursor, scroll.
- Two or more tabs are kept in Files' own `tabs` file when the window closes and reopened
  next run (loom-core `session`, Codex's checked format, round-trip test). One tab keeps
  nothing, so Files still starts where it was asked to.
- Split view (F3): the other folder beside this one, quieter; a click makes it active.
  It refreshes once a second while idle.
- Compress… dialog: a name field and a Zip / Tar.gz / Tar.zst / Tar radio list (look.rs
  sheet `choices`). Ctrl+Shift+A (zip) and Compress now pack every selected item into one
  archive, not just the one under the cursor. The archive is synced before it gets its
  name (Codex's durability fix).
- Ctrl+T no longer opens the Trash (it is a new tab in KDE); the Trash is in the sidebar.
  scripts/files_jobs_gate.py reaches it through Ctrl+L instead.
- Fixed: a typed location (Ctrl+L) with a slash in it was refused as "That name can't be
  used"; it is now handled before the name check.

Left out of #820's Loom: the text-list selection model and quick Places (the GUI already
has both), sexfiles staged_export (separate server work), archive member text preview (the
GUI's Quick Look covers files; archive members can be a follow-up).
