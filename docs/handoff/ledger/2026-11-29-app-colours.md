# 2026-11-29: every app gets its own colour

Andreas: apps get distinct colours and refined logos, not pink by default. The lips mark stays the rose-gold brand.

- `assets/icons/icons.txt`: new `tint NAME RRGGBB` lines, one per app (the one source).
- `sex_theme::app_accent`, `app_accents`, `app_tokens`; test refuses duplicate colours and unreadable text on them.
- `sex_icons::Palette::app` / `for_icon`: app icons are a tile in the app's colour with an ivory glyph (near-black on light tiles). Spotlight (sexdisplay) and Weft `Icons::draw_app` use it; files and line icons keep the brand palette.
- Weft `Theme::for_app`: a Weft program's accent is its own colour while Settings keeps the default accent (macOS "multicolour"); a picked accent wins. `weft::sexos::App::open` finds the app by its title's first word.
- `scripts/brand/icons.py` writes the tinted SVG/PNG app icons; `docs/BRAND.md` has the App colours table.
- Zebra jade and Vegavis coral come from their threads. Preview: https://claude.ai/artifact/GqPM8JS9S7J2pVuKakKG3b
