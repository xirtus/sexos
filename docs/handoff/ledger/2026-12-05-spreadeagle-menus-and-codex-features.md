# Spreadeagle: Codex's #820 features, menu bar, toolbar and dialogs

Replaces Spreadeagle's part of Codex's PR #820 (native-app combo). Only what today's
Spreadeagle lacked was ported; master's Loom Save/Open, unsaved question and ODS chart
reader (all 26 kinds) stay.

From #820:
- AutoFilter value menu (`filter_menu.rs`) with search, conditions (top/bottom N or N%,
  above/below average, comparisons joined by and/or) and the warnings they raise on import.
- ODS: validations, freeze panes (settings.xml), filters read and written.
- Safer saving: staged file, sync, rename (`replace_file`), with master's recovery naming.
- Test workbooks: filter-overflow.xlsx, formula-compat.ods, import-warning.ods, new welcome.xlsx.

New:
- Menu bar (File, Edit, Insert, Format, Data, Chart, View, Help; F10 opens it) and toolbar
  with line icons and tooltips, from the shared `sex_office::chrome`. Every item names its
  key and runs through the same key path.
- Real dialogs (`sex_office::form`) instead of status-line prompts: Go to Cell, Insert/Delete
  Rows or Columns, Insert Chart, Edit Chart, Sort by Several Columns, Filter Condition,
  Choice List. A refused command keeps the dialog open with the reason.
- Find / Replace is a KDE-style bar along the bottom of the grid; the filter list has real
  check boxes; the status line shows only the workbook name or the last result.

Left out: Codex's own chart restore path (master's reader covers more kinds) and its
unsupported-chart warnings.

x17 proof owed: menus, each dialog, find bar, filter check boxes.
