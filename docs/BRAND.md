# SexOS brand

The SexOS mark is a pair of rose-gold lips on warm charcoal, from Andreas' prototype (2026-11-16).

| File | Use |
| --- | --- |
| `assets/brand/sexos-lips.svg` | The mark, transparent, in its rich gradient. The master. |
| `assets/brand/sexos-lips-bright.svg` | Lighter gradient for small sizes on dark glass. |
| `assets/brand/sexos-lips-mono.svg` | One colour (`currentColor`), for print or single-ink use. |
| `assets/brand/sexos-lips-badge.svg`, `-badge-N.png` | The mark on a charcoal square, as in the prototype: icons, avatars. |
| `assets/brand/sexos-wallpaper.svg`, `-WxH.png` | The desktop wallpaper, the same layout Display draws. |

Colours: charcoal `#2e2a2b`; wallpaper gradient `#332e2f` to `#1c1919`; the mark runs left to right `#5e3f37`, `#9c6e5e`, `#f5aa8d`, `#ffc4a6` (bright: `#b07a66`, `#e2a084`, `#ffcaae`).

Rules:
- `scripts/brand/lips.py` is the one source of the shape. Change the curves there and run it (`--png` also renders the PNGs); it rewrites the SVGs and `crates/sex-pdx/src/brand_lips.rs`, so native drawing never drifts from the vector.
- Native code draws the mark with `sex_pdx::brand` (`draw`, or `coverage_row` with a cache), never a hand-copied bitmap.
- Our programs show only our own branding (see `DESIGN_GUARDRAILS.md`): the lips go where other systems put their own mark.

Where it shows: the Silkbar launcher button, the default wallpaper ("SexOS"), the kernel's boot screen header, the lock screen, the README and the website.

## Vegavis

Vegavis, the assistant, has its own mark in its own colours (Andreas, 2026-11-29: apps should not all share one colour). It shows Vegavis iaai, the Cretaceous Antarctic diving bird it is named after, drawn as the real bird: a slate back (`#3a3f47`), a pale throat, a coral-red beak (`#d9452f` to `#f4834f`) and orange webbed feet, on ice (`#eef3f6` to `#cfdbe3`).

| File | Use |
| --- | --- |
| `assets/brand/vegavis.svg` | The bird, transparent. The master. |
| `assets/brand/vegavis-mono.svg` | A one-colour (`currentColor`) silhouette. |
| `assets/brand/vegavis-badge.svg`, `-badge-N.png` | The app icon: the bird in ivory (`#f4f1ea`) on a black tile (`#1c1b1b`), as Andreas chose. |
| `assets/brand/vegavis-badge-color.svg` | The colour bird on an ice rounded square. |
| `apps/vegavis/assets/avatar-N.rgba` | The ivory bird on a black disc, drawn by the app beside answers and on its welcome screen. |

`scripts/brand/vegavis.py` is the one source; run it with `--png` after any change. The launcher's line glyph `app vegavis` in `assets/icons/icons.txt` keeps the same pose until launcher icons get their own colours.

## App colours

Every app has its own colour (Andreas, 2026-11-29): refined, distinct, and not pink by default. Only the lips mark keeps rose gold.

App icons are small illustrations in the style of the Vegavis bird and the Zebra mark (Andreas, 2026-11-29): filled, softly shaded shapes in two or three tones with at most one small colour detail, never thin line drawings. They follow the theme:
- Light theme: a rounded tile in the app's colour, lit slightly from above, with the artwork in ivory `#f4f1ea` and shade `#d8d2c6` (near-black on the light tiles: Kaleidoscope, Flirt, Mirror).
- Dark theme: a charcoal tile (`#3a3536` to `#1f1c1d`) with the artwork in the app's own colour, lifted for very dark colours.

Zebra is the only white tile (its black stencil on ivory); Vegavis is its mirror, an ivory bird on black. Date's artwork is the Maya Worldbridger (Cimi) from Dreamroot's day signs. The drawings live in `scripts/brand/app_art.py`, which writes them into icons.txt as `art` lines.

The one source is the `tint NAME RRGGBB` lines in `assets/icons/icons.txt`:
- `sex_icons::Palette::app(name)` draws the icon in the current theme's style (`sex_icons::set_dark`, set by Display and Weft from the theme) for the launcher, dock, Voyeur search and Weft `Icons::draw_app`; `Palette::app_in(name, Style)` picks a style.
- `sex_theme::app_accent(name)` and `app_tokens(mode, name, user_accent)` give an app's windows its colour as their accent (buttons, selection, focus), still following the light, dark and high-contrast setting.
- `scripts/brand/icons.py` writes the same icons as SVG and PNG: `svg/app` and `png/N` for light, `svg/app-dark` and `png-dark/N` for dark.

A new app picks a colour that is clearly apart from the others (sex-theme's test refuses duplicates) and adds its `tint` line with its `app` line.

| App | What | Colour | Hex |
| --- | --- | --- | --- |
| Spindle | Terminal | Oak | `#5c3b26` |
| Tatami | Settings | Taupe | `#7b7066` |
| Loom | Files | Azure | `#2a74d4` |
| Voyeur | Search | Sky | `#3a9fe0` |
| Assuit | Word processor | Cobalt | `#2a43a6` |
| Quil | Code editor | Gold | `#e2b42a` |
| Polyamour | 3D suite | Violet | `#7a3fd0` |
| Splicy | Video editor | Plum | `#9a3488` |
| Vellum | PDF reader | Oxblood | `#7c2731` |
| Qupid | Media player | Coral | `#e8583e` |
| Date | Calendar | Sage | `#5c8a68` |
| Moan | Audio studio | Red | `#c8283a` |
| Kaleidoscope | Browser | Tangerine | `#ee8a1c` |
| Abacus | Calculator | Graphite | `#3b4350` |
| Jot | Notes | Cork | `#a67a4c` |
| Bell | Notifications | Brass | `#b88a1e` |
| Flirt | Chat | Lime | `#79b52c` |
| Spreadeagle | Spreadsheet | Teal | `#1f8f84` |
| Mesh | System monitor | Forest | `#1d6a3a` |
| Zebra | AI engine | Ivory | `#f4f1ea` |
| Gaze | Pictures | Aqua | `#17aac0` |
| Gestalt | Drawing | Petrol | `#0e5f78` |
| sexshop | App store (sex-shop) | Navy | `#1c2c5e` |
| Mirror | Screenshots | Silver | `#9aa3ad` |
| Vegavis | AI assistant | Black | `#1c1b1b` |

## Vegavis

Vegavis, the assistant, has its own mark in its own colours (Andreas, 2026-11-29: apps should not all share one colour). It shows Vegavis iaai, the Cretaceous Antarctic diving bird it is named after, drawn as the real bird: a slate back (`#3a3f47`), a pale throat, a coral-red beak (`#d9452f` to `#f4834f`) and orange webbed feet, on ice (`#eef3f6` to `#cfdbe3`).

| File | Use |
| --- | --- |
| `assets/brand/vegavis.svg` | The bird, transparent. The master. |
| `assets/brand/vegavis-mono.svg` | A one-colour (`currentColor`) silhouette. |
| `assets/brand/vegavis-badge.svg`, `-badge-N.png` | The app icon: the bird in ivory (`#f4f1ea`) on a black tile (`#1c1b1b`), as Andreas chose. |
| `assets/brand/vegavis-badge-color.svg` | The colour bird on an ice rounded square. |
| `apps/vegavis/assets/avatar-N.rgba` | The ivory bird on a black disc, drawn by the app beside answers and on its welcome screen. |

`scripts/brand/vegavis.py` is the one source; run it with `--png` after any change. The launcher's line glyph `app vegavis` in `assets/icons/icons.txt` keeps the same pose until launcher icons get their own colours.
