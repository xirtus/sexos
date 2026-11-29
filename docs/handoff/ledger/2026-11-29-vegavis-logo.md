# 2026-11-29: Vegavis logo

Andreas asked for a vector logo for Vegavis that suits the SexOS style, with reference images of Vegavis iaai (a skeleton reconstruction and a drawing).

- `scripts/brand/vegavis.py` writes the mark (`assets/brand/vegavis.svg`, `-mono.svg`, `-badge.svg`, badge PNGs) and the app's avatar pixels (`apps/vegavis/assets/avatar-48.rgba`, `-128.rgba`).
- The bird is rose gold on charcoal, like the lips. Its wing is the lips' upper lip, and its beak is lip rose.
- `app vegavis` in `assets/icons/icons.txt` is now a line-drawn bird in the same pose. `scripts/brand/icons.py` regenerated the PNGs and the preview.
- The app draws the mark beside each answer and on its welcome screen, replacing the "V" disc.
- `docs/BRAND.md` has a Vegavis section.
