# 2026-11-29 Polyamour Noir look (thread "Make Polyamour fast and polished")

Andreas: Polyamour "will need serious glowup to match our style" (Loom/Quil Noir,
macOS / KDE polish, our branding only). Blender's layout, keys and operator names stay.

- `theme.rs`: SexOS Noir tokens (blue-black layers, crimson `SELECTED` #c72a4b,
  `ACCENT` #f43f5e). `theme::chrome` maps any dark neutral grey (<= 0x6a) an editor
  still names onto the Noir ramp as it is drawn (Painter::ink), so all 18k lines of
  editors share one palette; swatches and pickers draw exactly (`Painter::exactly`).
- Top bar: lips mark + "Polyamour" as the app menu (was an orange diamond); workspace
  tabs are pills in a track that ends before the Scene/ViewLayer selectors, extra
  tabs go in a "..." menu (`screen.workspace_set`). They used to run under the Scene box.
- Areas are rounded cards (radius 8) masked after drawing, so the 3D view's blit no
  longer squares them off. Editor-type buttons show icons (SexOS line icons via
  sex-icons, drawn cube/nodes/curve/keys for 3D editors) instead of "3D", "TL", "Prp".
- Outliner selection: inset rounded crimson rows like Loom's sidebar. Status bar: key-cap
  mouse hints, no version string. Viewport backdrop: Noir slate #2a2e38.
- New deps: sex-icons, sex-pdx (brand mark) in apps/polyamour.
