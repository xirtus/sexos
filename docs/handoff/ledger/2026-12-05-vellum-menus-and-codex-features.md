# Vellum: Codex's #820 features, menu bar, toolbar and dialogs

Replaces Vellum's part of Codex's PR #820 and closes #948 (text selection, Ctrl+C,
highlight and note on a selection are already on master from the megawave port).

Merged onto master's viewer, which keeps its persistent render cache, text selection,
Loom Save/Open and unsaved question:
- Forms: combo boxes (editable or not), single and multi-select lists, radio groups, a
  caret and selection in text fields, clicking a field on the page focuses it, a pointer
  menu for choices.
- Markup: region drag (Ctrl+R then drag), highlight colours (Ctrl+Shift+H) and opacity
  (Ctrl+Shift+O), highlight comments and note text edits from the annotation list,
  clicking markup selects it.
- One undo/redo history for fields and markup until save (Ctrl+Z / Ctrl+Shift+Z).
- Crash recovery copy, safer saves (staged, synced, renamed).
- Find: match case (Ctrl+Shift+M), phrases across line breaks and hyphenated words,
  any typed character.
- Visual signature (Ctrl+Shift+G), empty signature field (Ctrl+Shift+D), CMS signature
  check (Ctrl+Shift+V, vellum-edit `cms`), theme colours, shortcut card (Ctrl+Shift+/).

New: menu bar (File, Edit, View, Go, Annotate, Form, Help; F10) and toolbar from the
shared `sex_office::chrome`; sticky note, note/comment edits and visual signature ask in
dialogs (`sex_office::form`); the find bar is a KDE-style field.

Left out: Shibari-backed digital signing (Ctrl+Shift+B) and Files' conditional replace;
they need Shell/Files pieces that are not on master. The Shibari P-256 keeper change
is not taken; the CMS tests sign with p256 directly.

x17 proof owed: menus, dialogs, find bar, form choices, highlight colours, undo.
