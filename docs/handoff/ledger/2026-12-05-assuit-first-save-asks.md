# Assuit: first save of a new document asks where (2026-12-05)

x17 v330: Ctrl+S on a new Untitled.docx saved straight away instead of opening Loom's Save As.
Cause: `has_home()` read `!untitled && A || B`, and a new document's path ("./Untitled.docx")
does not start with '@', so B made it true. Now `!untitled && (A || B)`.
Bold: new test `bold_shows_on_the_page` proves Ctrl+B draws heavier text both on a selection
and for text typed after Ctrl+B (WordCraft bundles Source Sans/Serif Bold faces).
