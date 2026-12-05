# 2026-12-05 SilkBar "Window" menu title no longer clipped

Seen on the x17 (v344): the final "w" of the top bar's "Window" menu title was cut.

Cause: the four top-bar menu pills (File, Edit, View, Window) had fixed widths
(32/32/34/48 px at 1x) from before the Geist SemiBold 13 px UI font. "Window" now
measures 51 px, so Display's per-pixel label lookup, which only answers inside the
pill rect, dropped its last 3 px. View (31 px in 34) had 1.5 px to spare.

Fix:
- `sex_pdx::silkbar_menus::TOP_BAR_MENU_W` = measured title + 4 px each side
  (31/33/39/59). Shell hit-testing and Display share it, so clicks match drawing.
- Right limit raised from 290 to 300 px (`TOP_BAR_MENU_MAX_RIGHT`): all four pills
  still fit after the longest app pill (ends at 128 px), and `(300, 14)` in
  `virtio_gpu_gate.py` stays bar glass.
- Display bounds a menu title by its last glyph's ink (`ui_ink_end`), not its pen
  advance, so an overhanging final glyph keeps its edge.
- `crates/sex-font/tests/silkbar_menu_labels.rs` measures each title in Geist
  SemiBold at scales 1-3 against its pill, so a font change cannot cut one again.
  All static dropdown rows were measured too; none is cut.

## Follow-up: panel title ran under the menus (`notify` text, x17 v344/v347)

The panel title text (focused window title, or a new notification) was drawn
from 52 px all the way to the workspace dots, while its pill glass stopped at
128 px. A long title, or a notification such as `notify`'s, ran on under
File/Edit/View. Now the text stops at its pill's inner edge and ends with an
ellipsis when cut (`panel_title_fit`, cut at a character boundary, cached for
the last title). A notification shows only its first line there. One helper,
`app_pill_right_for`, gives the pill edge to its glass, its text and the menus.
