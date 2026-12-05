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

## Named grid areas (same day)

sex-html gains `grid-template-areas` and `grid-area: name` (`Style::grid_areas`,
`Style::grid_area`, `Layout::grid_by_areas`): named items take their area's cells and
may span rows; unnamed items fill cells no area claims; rows are content-high, and an
item that spans rows adds what it still needs to its last row. Wikipedia's Vector 2022
page now has its side contents column, article and Appearance panel in place (page
height 60,808 -> 32,616 px at 1400 wide, layout 115 -> 48 ms on the host). Test:
`grid_template_areas_place_items_by_name_and_span_rows`. Still wrong there: the
infobox table overflows its width.

## Infobox lists (same day)

- An inline-block with automatic width shrinks to fit: it is no wider than the line
  it sits in unless its longest word needs more (`Layout::atomic`). It used to take
  its full one-line width and run out of table cells.
- Plain text from `::before`/`::after` (`content: ", "`) is laid out
  (`Style::generated_text`), in the element's own font and colour, for inline
  elements and at the first/last line of block containers. Escapes (icon fonts),
  counters, `attr()`, and positioned, floated, hidden or own-font pseudo-elements
  are still skipped.
Test: `inline_block_list_in_a_table_cell_wraps_inside_the_cell`.
