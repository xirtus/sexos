# Megawave port: Display hover damage bands fold duplicates

From `backup/megawave/integrated` commit 1cce4504 (wave 1, "damage coalescing"), as a diff.
`damage::Bands::add` now folds a new rectangle into a band it duplicates, contains, is
contained by, continues exactly, or overlaps with no extra area, before taking a slot; when
the slots run out it still falls back to the joined rectangle. Gemini's doc comment promised
a minimum-waste merge when full, which the code does not do; reworded.
Tests: two new cases in `tests/display_surface_groups.rs`; `scripts/display_surface_groups_gate.sh` passes.
x17: hover over overlapping/adjacent windows; no leftover hover highlights or torn edges.
