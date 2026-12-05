# Quil: symbols, go to definition, word completion, Git changes (from Codex's #820)

Replaces Quil's part of Codex's PR #820. Codex built these on the old single-file Quil
with a helper process; today's Quil is quil-core + quil-ui (Kate-style), so the useful
parts were taken into quil-core and given quil-ui commands, menus and the list overlay.

From #820 (quil-core): `lsp` (declaration outline, definition, completion, bracket
checks), `git` (index parsing, blob ids, branch name, staging helpers), `draft`
(recovery snapshot format, not wired yet), Ctrl+D continuing past wrapped matches,
Rust raw strings / Python f-strings / JS template highlighting, per-tab syntax
checkpoints, the shortcut rows helper.

New in quil-ui:
- Go to Symbol (Ctrl+Alt+M, Go menu): fn/struct/enum/trait/class list, type to filter.
- Go to Definition (F12): the single declaration of the name under the cursor.
- Complete Word (Ctrl+Space): declarations and keywords, then words already in the file.
- Check Brackets (palette; Ctrl+Shift+M in VS Code keys).
- Changed Files (Ctrl+Alt+G, Go menu): tracked files that differ from the Git index,
  deleted files and conflicts, branch name; Enter opens the file.
All in-process from the open document; no language server process.

Left out: the stdin/stdout LSP helper, staging and diffs in the window, hover.
x17 proof owed: each command on a Rust file and on a Git folder.
