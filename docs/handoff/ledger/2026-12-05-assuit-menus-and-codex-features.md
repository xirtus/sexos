# Assuit: menu bar, toolbar, styles panel and Codex's writer features

2026-12-05. Codex's Assuit work (PR #820's 48 Assuit commits, PR #946's writer
chrome) was written before Loom Save/Open (#911) and the megawave port. It is
carried onto today's Assuit here instead of merging those branches.

What changed:
- Menu bar (File, Edit, Insert, Format, Layout, Tools, View, Help) with
  drop-down menus that show each shortcut; F10 opens it, arrows move, Enter
  runs, Esc closes. An icon toolbar (sex-icons line icons) for New, Open, Save,
  Undo/Redo, Cut/Copy/Paste, Bold/Italic/Underline, lists, table, picture, link,
  find, spelling, zoom. A clickable paragraph styles panel beside the pages in
  windows 900 px and wider. Each menu item and button runs the same code as its
  key (`chrome::Act::Key`), so they cannot drift apart.
- Ctrl+N starts a new document (`Untitled.docx`, `Untitled 2.docx`, ...); its
  first Ctrl+S opens Loom's Save As. New with unsaved changes asks Save, Discard
  or Cancel, like Open and Close.
- From #820: tables (insert, edit rows/columns, merge/split, shading, borders,
  DOCX table styles gallery, repeating header rows), pictures (insert, alt text,
  width, crop, text flow), lists (formats, levels, restart), paragraph spacing
  and indents, footnotes and endnotes (insert, edit, convert, options),
  hyperlinks (insert, edit, remove), table of contents, page numbers, headers
  and footers per section, paper size, margins, print preview, PDF of chosen
  pages, spelling (F7, was Ctrl+Shift+Y in #820; Ctrl+Shift+Y stays the style
  list), spelling marks, proofing language, custom dictionary and Hunspell
  dictionaries, shared clipboard, theme following, shortcut reference
  (Ctrl+Shift+/), staged saves that replace a file in one rename, recovery
  writes that retry after a failure.
- Kept from master: Loom Save As/Open, the unsaved-changes question, recovery
  copy names for Loom-chosen files.
- Left out: #946's vendored craft-font-store copy (Assuit builds without it),
  its guide fixtures, and #820's QEMU gate changes (prompts are unchanged from
  #820; the gate on master still covers open, edit, save, find, replace, styles).

- Dialogs instead of #820's one-line status prompts: every command that needs
  input opens a card with labelled text boxes and segmented choices, Cancel and
  OK (`form.rs`, `dialogs.rs`); a refusal from the command shows in the dialog.
  Insert > Picture opens Loom. Find/Replace is a KDE-style find bar along the
  bottom; spelling (F7) is a card listing suggestions. Assuit takes Tab now
  (Shell's DESKTOP_KEYS), so Tab moves between dialog fields and types tabs.
