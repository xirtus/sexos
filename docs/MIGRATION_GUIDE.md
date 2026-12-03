# SexOS 1.0 RC — 60-Second Switcher & Migration Guide

Welcome to **SexOS 1.0 RC**. This guide is built for switchers coming from **macOS**, **Omarchy / Arch / Hyprland Linux**, and **Windows** who want to boot, migrate their daily environment in under a minute, and master SexOS's capability-first workflow.

---

## 1. Booting the UEFI Live-USB & 60-Second First-Boot Onboarding (`OobeWizard`)

1. Write the SexOS 1.0 RC UEFI image to a USB drive and boot via UEFI (x86_64).
2. On first boot, **Silk Shell** launches **`OobeWizard`** (`servers/silk-shell/src/oobe_wizard.rs`), a deterministic 7-step setup calibrated to **60 seconds**:

| Step | Title | Est. Time | Optional? | What You Configure |
| :-: | :--- | :---: | :---: | :--- |
| 1 | **Welcome to SexOS** | 5 s | No | Select **Begin Setup** |
| 2 | **Language & Keymap** | 10 s | No | Display language & keyboard layout |
| 3 | **Network & Wi-Fi** | 12 s | Yes | Join Wi-Fi now or continue offline |
| 4 | **Display Scale & Wallpaper Accent** | 10 s | No | Integer scaling (`100%`–`300%`) + Weft theme preset (`Noir`, `Alabaster`, `Nord`, `Tokyo Night`, `Rose Pine`) or `Silk Crimson` accent |
| 5 | **Collar Trust Profile** | 13 s | No | Choose `Strict Collar`, `Balanced Collar` (recommended), or `Developer Collar` |
| 6 | **Tatami Migration (Optional)** | 10 s | Yes | Pick source (`Omarchy / Linux`, `macOS`, `Windows`, or `Browser Bookmarks`) |
| 7 | **Ready for Silk Shell** | 0 s | No | Select **Enter Desktop** |

> [!NOTE]
> Under every Collar profile (`Strict`, `Balanced`, and `Developer`), package **`graft`**, package **`prune`**, system **`hotswap`**, and **`Reboot`** always require explicit human confirmation through a Collar Consent Card. `Balanced` and `Developer` allow `X9` continuity clipboard offers from paired peers by default; `Strict` prompts for every continuity share too.

---

## 2. 1-Click Tatami Migration (`OsMigrator`)

You can run **Tatami Migration** during Step 6 of `OobeWizard` or anytime later from **Tatami Settings** (`apps/settings/src/os_migrator.rs`). `OsMigrator` parses your existing configs directly into native SexOS profiles without executing untrusted scripts:

### What Gets Imported & Automatically Remapped

| Source Config | Legacy Format Supported | Native SexOS Target |
| :--- | :--- | :--- |
| **Hyprland / Omarchy Keybinds & Rules** | `hyprland.conf` (`$var` expansion, `bind*`, `windowrulev2`, `windowrule`) | Translated to `SilkAction` (`CloseWindow`, `SwitchWorkspace`, `MoveToWorkspace`, `ToggleFloating`, `ToggleFullscreen`, `FocusDirection`, `LaunchApp`). Legacy apps are auto-remapped: `firefox`/`chrome`/`chromium`/`brave`/`zen-browser` → **`kaleidoscope`**; `alacritty`/`ghostty`/`kitty`/`wezterm`/`foot`/`gnome-terminal`/`konsole` → **`spindle`**; `nautilus`/`thunar`/`dolphin`/`nemo`/`pcmanfm` → **`loom`**. |
| **Terminal Color Palettes** | Alacritty TOML (`[colors.primary]`, `[colors.normal]`, `[colors.bright]`) & Ghostty `key=value` (`palette = N=#rrggbb`) | Converted to `ProfileSync` `[theme]` entries (`background`, `foreground`, `accent`, `ansi_0`..`ansi_15`) and matched to the closest Weft preset. |
| **Browser Bookmarks** | Chrome, Firefox, and Safari Netscape Bookmark HTML exports (`<H3>` folders + `<DT><A HREF>`) | Imported into **Kaleidoscope** preserving nested folder hierarchy; non-navigable `javascript:` URLs are automatically stripped. |
| **Git Configuration** | `~/.gitconfig` (`[user]` name/email, `[init]` `defaultBranch`, `[alias]`) | Imported into your SexOS Git profile. |
| **SSH Host Aliases** | `~/.ssh/config` (`Host`, `HostName`, `User`, `Port`) | Imported into Spindle's SSH host list. Wildcard `Host *` stanzas are skipped. |

> [!IMPORTANT]
> **Private Key Safety Guarantee:** `OsMigrator` **never copies raw private keys**. Inline `-----BEGIN ... PRIVATE KEY-----` blocks are unconditionally rejected, and `IdentityFile` paths are skipped by default (`SshImportOptions::include_identity_files = false`) unless you explicitly opt in. Generate or import SSH keys directly inside SexOS after onboarding.

---

## 3. Command & Concept Rosetta Stone

SexOS replaces ambient root administration with **Collar** least-privilege capabilities and uses canonical arborist/fabric verbs (`graft`, `prune`, `hotswap`, `Reboot`) across the desktop, Tatami Settings, and **Spindle** (`apps/spindle`).

| Task | Legacy Linux (Arch / Omarchy) | macOS | Windows | SexOS 1.0 RC Canonical Equivalent |
| :--- | :--- | :--- | :--- | :--- |
| **Elevate privileges** | Legacy Linux `sudo` / `uid 0` / `polkit` | `sudo` / Touch ID / TCC | UAC Administrator | **No root account.** **Collar** (`servers/collar`) grants scoped, revocable per-action capabilities via a Silk Shell Consent Card. |
| **Install OS or package** | `pacman -S` / `apt install` | `brew install` / `.dmg` | `winget install` / `.msi` | **`graft`** via **Patchwork** (`apps/store`) or signed `SEXPKG01` (`crates/sex-pkg`). Every package manifest declares the exact grants it asks for; nothing is granted silently. |
| **Uninstall package** | `pacman -Rns` / `apt remove` | Drag to Trash / `brew uninstall` | `winget uninstall` | **`prune`** (revokes package files and associated Collar grants cleanly). |
| **System / kernel upgrade** | Kernel upgrade + reboot | Software Update + restart | Windows Update + restart | **`hotswap`** — live A/B system upgrade with zero reboot required (or staged into the alternate A/B slot). |
| **Restart machine** | `reboot` | Restart | Restart | **`Reboot`** (canonical UI label in Silk Shell palette, Spindle, and Collar `Right::Power`). |
| **Terminal** | Alacritty / Ghostty / Kitty | Terminal.app / iTerm2 | Windows Terminal | **Spindle** (`apps/spindle`, powered by `sex-vt` at 1.52 ms/frame). |
| **Browser** | Firefox / Chrome / Brave | Safari / Chrome | Edge / Chrome | **Kaleidoscope** (`apps/kaleidoscope`) with built-in tracker blocking, Reader Mode, and `SXCH` v1 Qupid cinema handoff. |
| **File Manager** | Nautilus / Thunar / Dolphin | Finder | File Explorer | **Loom** (`apps/files`) backed by `sexfiles` (`X9` VFS + HNSW Semantic Index). |
| **Media Player** | mpv / VLC / Celluloid | QuickTime / IINA | Media Player / VLC | **Qupid** (`apps/play`, `/bin/qupid`) + **BrootLite** (`apps/brootlite`) for Stremio/Swarm/Kodi discovery. |
| **Office & PDF** | LibreOffice / Evince / Zathura | Pages / Numbers / Preview | Word / Excel / Acrobat | **Assuit** (`.docx`/`.odt`), **Spreadeagle** (`.xlsx`/`.ods`), **Vellum** (`apps/pdf`, 20.00 ms 1080p render), **Jot** (`apps/jot`). |
| **Run Windows / Linux / Wasm binaries** | Wine / Proton / Docker | CrossOver / Rosetta | Native / WSL | **Crossdress** (`apps/crossdress`, `crates/sex-crossdress` with `epoll_uring_shim` & Drag VT-x/SVM cells — runs 64-bit Windows PE/CLAP plugins & Linux shims with zero guest OS) and **WASI Preview 2** (`crates/sex-wasm/src/wasi_preview2.rs`). |

---

## 4. Keyboard Shortcuts & Workspace Mastery

Silk Shell (`servers/silk-shell`) intercepts desktop-level shortcuts cleanly so applications never receive half a chord (`desktop_keys.rs`, `scratchpad.rs`).

### Desktop & Window Control (`desktop_keys.rs`)
| Shortcut | Action |
| :--- | :--- |
| **`Alt + Space`** | Open / close the frosted **Spotlight / Command Palette** (apps, semantic file recall, `Graft`, `Reboot`) |
| **`Alt + Tab`** / **`Shift + Alt + Tab`** | Switch forward / backward between open windows (`Escape` cancels; releasing `Alt` commits) |
| **`Alt + F4`** | Close the focused window |
| **`Alt + F10`** | Maximize or restore the focused window |
| **`Alt + =`** / **`Alt + -`** / **`Alt + 0`** | Increase, decrease, or reset text size in the focused window |
| **`Ctrl + Alt + =`** / **`-`** / **`0`** | Increase, decrease, or reset global desktop text scale |
| **`VolumeUp` / `VolumeDown`** | Adjust speaker output volume (`Ctrl + VolumeUp/Down` steps microphone gain) |

### Instant Scratchpads & Power Ergonomics (`scratchpad.rs`)
| Shortcut | Action |
| :--- | :--- |
| **`Super + Grave`** (``Super + ` ``) | Toggle the centered dropdown **Spindle** terminal scratchpad (remembers geometry across Spaces) |
| **`Super + Shift + A`** | Toggle the **Vegavis** local AI assistant scratchpad |

> [!TIP]
> **Office Shortcuts:** Both **Assuit** and **Spreadeagle** preserve muscle-memory shortcuts (`Ctrl+S` save, `Ctrl+Z`/`Ctrl+Y` undo/redo, `Ctrl+P` export PDF beside the file, `Ctrl+G` jump to page/cell).

---

## 5. Safe A/B `hotswap` Rollback & Recovery

SexOS maintains two immutable system slots (**`Slot A`** and **`Slot B`**, `BootSlotId` in `servers/silk-shell/src/oobe_wizard.rs`) so updates can never brick your workstation:

1. **Live `hotswap`:** When you approve a system update via Collar, SexOS stages the new image into the inactive slot (or performs a live `OP_HOTSWAP_PART` kernel/server `hotswap`).
2. **Automatic Health Fallback:** If a newly updated slot fails to pass boot health checks **`3` consecutive times** (`DEFAULT_AUTO_FALLBACK_THRESHOLD = 3`), the bootloader automatically reverts to the last known-good alternate slot (`SlotA <-> SlotB`).
3. **Graphical Rollback Boot Menu:** At any time, you can open the graphical A/B `hotswap` rollback menu in Silk Shell, select the healthy alternate slot, and confirm **`Reboot`** through Collar (`RebootAction`).
4. **Session & Window Preservation:** During a live Silk Shell restart or `hotswap`, `BootProfile::CrashRecovery` (`servers/silk-shell/src/boot_policy.rs`) preserves every running user window untouched.
5. **AI Agent 1-Click Undo:** If a local AI agent performed approved file edits, `graft`, or `prune` operations, Collar's **`ActionUndoJournal`** (`servers/collar/src/ai_agent_guard.rs`) reverses them deterministically in LIFO order.
