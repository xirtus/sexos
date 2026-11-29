# Super launcher and Control Hub: one panel (2026-11-29)

Andreas, x17 test 48: Super opened Spotlight and the Control Hub as two windows of different
shapes and sizes, with a gap, different glass and different heights; "it looks weird and disjointed".

- `sex_pdx::meta_hub::Layout::compute` (MODE_SPOTLIGHT): the hub docks flush against Spotlight's
  right edge with the same top and height (step 0), before the old gapped placements.
- `sex_pdx::spotlight::Layout::new`: centres Spotlight plus the hub's width (`HUB_DOCK_W` 348,
  `HUB_DOCK_MIN_W` 216 logical px) so the pair sits in the middle of the screen. The hub is only
  ever shown with Spotlight (`meta_hub_glue::current_anchor`).
- Hub tiles may grow to 76 px (was 54) so the column fills Spotlight's 540 px height.
- sexdisplay `meta_hub::palette` (dark) and glass tints use Spotlight's menu colours and alphas,
  so both halves are the same glass, rim, tiles and text.
- tests/meta_hub.rs asserts flush, level and centred on every screen size where both fit.

## Light/Dark in the Control Hub

Andreas: "the control hub should have light and dark mode built in". The Accent tile now holds a
sun/moon button (`HitTarget::BtnTheme` = 25, wire hover limit 25, `Layout::btn_theme`): a moon in
Light, a sun in Dark. It runs the Shell's `toggle_theme_mode` (the Super+Shift+T path: sets
`appearance.theme` and repaints), so everything that follows the theme follows it, and logs
`[shell.meta_hub.theme] mode=N`. The accent swatch moved left of the button. tests/meta_hub.rs
`accent_tile_holds_the_light_dark_button`.
