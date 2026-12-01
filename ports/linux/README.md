# Kaleidoscope on Linux

This is a single-window Linux desktop shell for Kaleidoscope. Tk provides the address bar and navigation controls. Kaleidoscope's Rust renderer loads and paints HTML, runs QuickJS, and receives page input through the same protocol as the macOS application.

For Debian or Ubuntu, the desktop launcher needs `python3-tk`, `python3-pil.imagetk`, and `curl`. Building the renderer needs the repo's Rust toolchain. On x86-64, the native QuickJS build also needs `clang`, `llvm`, and `wabt` with its runtime headers. The renderer uses Wasmi for QuickJS on Linux ARM64. Run these commands from the repository root:

```sh
./ports/linux/build.sh
./target/kaleidoscope-linux/kaleidoscope https://xirtus.com/
```

Keep the generated launcher and `kaleidoscope-render` together. To use a previously built renderer, pass `--renderer /path/to/site` to `ports/linux/kaleidoscope`. A rendering fixture can be supplied with `--snapshot /path/to/saved-pages`; normal use loads HTTP and HTTPS URLs. Under Wayland the Tk build may require XWayland.

Use Ctrl+L to edit the address, Enter to open it, Alt+Left and Alt+Right for history, and Ctrl+R or F5 to reload. Pass a URL as the first positional argument to set the initial page.
