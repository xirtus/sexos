# 2026-11-29: Vegavis logo

Andreas asked for a vector logo for Vegavis that suits the SexOS style, with reference pictures of Vegavis iaai. He then asked for the bird to look like a real one, in its own colours, so that apps don't all share the rose gold.

- `scripts/brand/vegavis.py` writes:
  - the mark: `assets/brand/vegavis.svg`, `-mono.svg`, `-badge.svg` and the badge PNGs
  - the app's avatar pixels: `apps/vegavis/assets/avatar-48.rgba` and `-128.rgba`
- The bird has a slate back, a pale throat, a coral beak and orange feet, on ice. This follows Andreas' drawing.
- `app vegavis` in `assets/icons/icons.txt` is a line-drawn bird in the same pose. The thread "Give every app its own color" owns the launcher colours.
- The app draws the mark beside each answer and on its welcome screen, replacing the "V" disc.
- `docs/BRAND.md` has a Vegavis section.
- Andreas then chose white on black for the app icon: `vegavis-badge.svg` and the avatar are the ivory bird on a black tile (`#1c1b1b`, the app colours palette), and the colour bird stays as `vegavis-badge-color.svg`.
