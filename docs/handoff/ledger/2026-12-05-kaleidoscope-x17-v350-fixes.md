# Kaleidoscope: fixes from the first x17 run of test build 350 (2026-12-05)

- **Address bar replaces instead of appending.** Focusing the address (click, Ctrl+L,
  the context menu's Select All) or Ctrl+A marks the whole address selected
  (`sex_web::select_omnibox`, drawn highlighted); the next character or Backspace
  replaces it, any other key just drops the selection.
- **A YouTube video opened from the home or search page gets the native watch view.**
  The page moves with `history.pushState`, which the browser never followed
  (`Document::history` was never set by apps/web), so the watch view only came up for
  a typed watch address. On YouTube origins the document now has a `PageHistory`, and
  `after_script` turns a push or replace to a watch address into a real visit
  (`[web.watch.pushed]`). Other sites are unchanged.
- Found, not fixed here: Wikipedia's Vector 2022 skin lays out with
  `grid-template-areas` and named `grid-area`s, which sex-html does not have (columns
  only): squeezed body column, overlapping infobox. Same on master before the port.
