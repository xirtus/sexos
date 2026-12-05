# Program full screen on master, kept like a macOS full-screen Space (2026-12-05)

Program full screen came from Codex's Image 66 work and lived only on the x17
test tree. This change brings it to master and fixes how it behaves when
another window opens. Before, a full-screen Stream Tube lost full screen as
soon as Qupid opened.

## What changed

- `crates/sex-pdx/src/fullscreen.rs`: wire. `OP_REQUEST` 0x10c (app to Shell),
  `DISPLAY_SET` 0x10d (Shell to Display), state notice class `STATE_CLASS` over
  the ordinary 0x202 input envelope.
- `crates/sex-app`: `Window::request_fullscreen(bool)` and `Window::fullscreen()`.
- `servers/sexdisplay`: `FULLSCREEN_SURFACE`; `fullscreen::paint` draws one
  program pixel page edge to edge (scaled for the one frame before the program
  answers its resize). Cleared when the surface or program goes away.
- `servers/silk-shell/src/fullscreen.rs`: up to 4 programs can hold full screen;
  Display presents the focused one. When another window takes focus (a newly
  opened app, Super+Enter, Alt+Tab, another Space), the full-screen program steps
  aside: presentation stops and its frame is minimized, so it is never drawn as a
  tile at full-screen size. Refocused, it is presented again at once with no
  resize. Leaving full screen is explicit: Escape, Super+F, the app's request,
  or a WM action that moves or reshapes the window. Overlays (lock, overview,
  switcher, Spotlight, palette) pause presentation only.
- Shell input: pointer and wheel go straight to the presented program; hot
  corners pause; Super+F = `fullscreen::toggle` (zoom when the focus is not a program).
- Qupid (`apps/play`): full-screen button, double-click and F/Escape; the
  picture is fitted to the client area (`viewport.rs`). QEMU gate
  `scripts/qupid_fullscreen_gate.py`.
- Gates: http_content/https_asset held-input contracts updated for the
  full-screen lines in `browser_wheel_destination` and `app_input_poll`.

## Proof

x17: v345 test image (Stream Tube full screen, then `run qupid`).
