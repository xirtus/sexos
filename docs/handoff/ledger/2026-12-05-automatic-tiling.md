# 2026-12-05 Automatic tiling (Hyprland/Omarchy style), stage T1

Thread "Add automatic tiling and hide-away bars". Branch claude/project-thread-31rqxg.
Design: https://claude.ai/artifact/PkFZCd1gan8z4qHKdWRp9A

## What changed
- Windows tile automatically by default and stay tiled when the mouse touches them.
  Dragging a tiled window by its title bar (or rim) moves it within the tiling: the
  tile under the pointer is outlined (the snap preview Display already draws), and
  letting go trades places with it; anywhere else it glides back. Dragging a tiled
  window's edge moves the border it shares with its neighbours (dwindle split, or
  the master column width). Only "Don't Tile" makes a window float.
- New workspaces start in dwindle (Hyprland's default) instead of master-stack.
  `wm::Tiling::STARTING`; `Tiling::DEFAULT` keeps master-stack for the tests.
- Dwindle splits remember a ratio per split (`layouts.rs` Node.pct, `Dwindle::resize`).
- Title-bar window menu: "Float"/"Tile" now read "Don't Tile"/"Tile Again".
- "Arrange windows: Tiling / Freely" in three places: first-run setup (new
  "Windows" step between Account and Screen & Lock), Tatami › Desktop › Windows
  (with the tiling layout: Dwindle / Master / Grid), and a Windows row in the
  Super launcher's Control Hub. Freely keeps the old behaviour (a dragged or
  resized window floats).
- Shell glue: `servers/silk-shell/src/tile_drag.rs`.

## ABI / settings (named)
- sex_config keys 64 `desktop.arrange` (automatic|free, default automatic) and
  65 `desktop.tile_layout` (dwindle|master|grid, default dwindle).
- sex_pdx::meta_hub: state bit 52 `tiling`; HitTarget 26 BtnTiling, 27 BtnFreely;
  Layout gains `windows_row`, `btn_tiling`, `btn_freely`.

## Tests
- tests/window_groups.rs (dwindle resize, drop target, master border), tests/meta_hub.rs
  (Windows row geometry, hit test, wire), tests/decorations.rs labels, settings setup
  walk (Windows step), scripts/window_manager_gate.py now expects dwindle first.

## Owed
- x17 proof (drag a tiled window onto another, drag an edge, Control Hub switch, setup step).
- Next stages: T2 smoother glide, T3 hide-away title bars, T4 hide-away SilkBar, T5 Hyprland-look button.
