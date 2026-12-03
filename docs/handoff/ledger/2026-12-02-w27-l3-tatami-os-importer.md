# W27-L3 Handoff Ledger — Tatami 1-Click Omarchy/Linux/macOS Dotfile & Browser Migrator

- **Date:** 2026-12-02
- **Lane:** W27-L3 (Tatami 1-Click Omarchy/Linux/macOS Dotfile & Browser Migrator Engineer)
- **Branch:** `next-wave/w27-l3-tatami-os-importer`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`

## Summary of Changes

1. **Created `apps/settings/src/os_migrator.rs`** (`no_std` + `alloc`, zero warnings under `-D warnings`):
   - **Core types:** `OsMigrator`, `MigrationReport`, `ImportedKeybind`, `ImportedWindowRule`, `SilkAction`, `ImportedTheme`, `ThemeFormat`, `ImportedBookmark`, `ImportedGitConfig`, `ImportedSshHost`, `SshImportOptions`.
   - **Omarchy / Hyprland importer (`import_hyprland_conf`):** expands `$var = value` bindings, parses `bind*` directives (`killactive`, `workspace`, `movetoworkspace`, `togglefloating`, `fullscreen`, `movefocus`, `exec`) and `windowrulev2`/`windowrule` matchers into SexOS Silk-Shell equivalents, remapping legacy apps to native SexOS apps (`firefox`/`chrome`/`chromium`/`brave` -> `kaleidoscope`, `alacritty`/`ghostty`/`kitty`/`wezterm` -> `spindle`, `nautilus`/`thunar`/`dolphin` -> `loom`).
   - **Alacritty / Ghostty theme importer (`import_terminal_theme`):** parses Ghostty (`palette = N=#rrggbb`, `background`, `foreground`, `cursor-color`) and Alacritty TOML (`[colors.primary]`, `[colors.normal]`, `[colors.bright]`) hex color palettes into `ImportedTheme` with ANSI 0..15 slots, integer RGB-distance Weft preset suggestion (`noir`, `alabaster`, `nord`, `tokyo-night`, `rose-pine`), and `ProfileSync`-compatible `[theme]` export (`to_profile_theme_entries` / `to_profile_theme_section`).
   - **Chrome / Firefox bookmark importer (`import_netscape_bookmarks_html`):** parses `<DT><A HREF="...">Title</A>` entries with nested `<H3>`/`<DL>` folder paths, decodes HTML entities, and skips non-navigable `javascript:` bookmarklets safely.
   - **Git / SSH config importer (`import_gitconfig`, `import_ssh_config`):** extracts `[user]` name/email, `[init]` `defaultBranch`, `[alias]` entries, and OpenSSH `Host`/`HostName`/`User`/`Port` stanzas; strictly skips inline private key blocks (always) and `IdentityFile` directives unless `SshImportOptions::include_identity_files` is explicitly opted in.
   - **Unit tests (6 tests):** covers Hyprland binds/windowrules + SexOS app remapping, Ghostty hex theme parsing + `ProfileSync` export, Alacritty TOML 16-color palette parsing, Netscape bookmark HTML nested folders + unsafe URL filtering, Git/SSH config import with private key guard & opt-in, and `MigrationReport` aggregation.

2. **Wired module and host gate:**
   - Added `mod os_migrator;` to `apps/settings/src/main.rs`.
   - Registered `rustc --edition 2021 --test -D warnings apps/settings/src/os_migrator.rs` in `scripts/settings_host_gate.sh`.

## Guardrails Checked

- `/Users/xmacbookm5/Projects/Sex` (main worktree) and `servers/sexgpu-nv/`: untouched.
- Zero `sudo`, `uid 0`, `hotwire`, or `inject` in UI strings or module source; canonical SexOS naming preserved.

## Verification

| Check | Result |
|---|---|
| `rustc --edition=2021 --test -D warnings apps/settings/src/os_migrator.rs` | **6 passed, 0 failed** |
| `bash scripts/settings_host_gate.sh` | **PASS** (all suites green, including 6 new `os_migrator` tests) |
| `cargo check -p settings --target x86_64-sex.json -Z build-std=core,alloc -Z json-target-spec` | **PASS** (0 warnings in `os_migrator.rs`) |
| `python3 scripts/tests/test_ui_naming_guardrails.py` | **6/6 PASS** |
