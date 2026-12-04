# Megawave port: Display decoration uses corner/shadow LUTs

From `backup/megawave/integrated` commit 4a89f04c (wave 2), as a diff. `decor.rs` takes corner
coverage and row insets from `decor_lut` (compile-time tables for radii 6-32, falls back to
`window_shape` for other radii) and draws shadows with a 9-slice Gaussian LUT instead of
`window_shape::shadow_alpha` (quadratic). This changes how shadows look. `main.rs` gains only
`mod decor_lut;`.
Tests: `tests/display_decor.rs` (23 pass), sexdisplay image build, `key_bytes.py` clean.
x17: window corners and shadows look right at 1x and 2x, no seams at corner/edge slices.
