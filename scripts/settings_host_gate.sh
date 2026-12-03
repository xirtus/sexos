#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Settings on the host: the sex-config schema, file format and protocol, and the
# Settings program's pages, search and value steps (apps/settings/src/model.rs).
set -euo pipefail
cd "$(dirname "$0")/.."
cargo test -q --locked -p sex-config -p sex-time
cargo test -q --locked -p sex-config --features password
out="$(mktemp -d)"; trap 'rm -rf "$out"' EXIT
rustc --edition 2021 --crate-type rlib --crate-name sex_config crates/sex-config/src/lib.rs -o "$out/libsex_config.rlib"
rustc --edition 2021 --test -A dead_code --extern sex_config="$out/libsex_config.rlib" apps/settings/src/model.rs -o "$out/settings-model"
"$out/settings-model" -q
rustc --edition 2021 --test -A dead_code --extern sex_config="$out/libsex_config.rlib" apps/settings/src/setup.rs -o "$out/settings-setup"
"$out/settings-setup" -q
rustc --edition 2021 --test -A dead_code apps/settings/src/grants.rs -o "$out/settings-grants"
"$out/settings-grants" -q
# Tatami's R3 pages: About's lines, and the Shell's reading of the Shortcuts page.
rustc --edition 2021 --test -A dead_code apps/settings/src/about.rs -o "$out/settings-about"
"$out/settings-about" -q
# Updates, Storage and About's version and image hash: Files' lines (sex_pdx::facts) as text.
rustc --edition 2021 --test -A dead_code apps/settings/src/facts.rs -o "$out/settings-facts"
"$out/settings-facts" -q
# Live OTA update index parsing, URL builders and user-configurable dotfiles.conf.
rustc --edition 2021 --test -A dead_code apps/settings/src/updates.rs -o "$out/settings-updates"
"$out/settings-updates" -q
# Atomic settings profile sync, semantic diffing, preset switcher, and rollback stack.
rustc --edition 2021 --test -A dead_code apps/settings/src/profile_sync.rs -o "$out/settings-profile-sync"
"$out/settings-profile-sync" -q
# OS-wide accessibility configuration model and clamping/validation.
rustc --edition 2021 --test -A dead_code apps/settings/src/a11y_settings.rs -o "$out/settings-a11y"
"$out/settings-a11y" -q
# Tatami 1-Click Switcher Importer (Omarchy/Hyprland, Alacritty/Ghostty, bookmarks, git/SSH).
rustc --edition 2021 --test -D warnings apps/settings/src/os_migrator.rs -o "$out/settings-os-migrator"
"$out/settings-os-migrator" -q
rustc --edition 2021 --test -A dead_code --extern sex_config="$out/libsex_config.rlib" tests/shortcuts.rs -o "$out/shortcuts"
"$out/shortcuts" -q
rustc --edition 2021 --test -A dead_code tests/screen_state.rs -o "$out/screen-state" && "$out/screen-state" -q
# Idle held off while media plays: the Shell asks Bell before an idle step.
rustc --edition 2021 --test servers/silk-shell/src/idle_media.rs -o "$out/idle-media" && "$out/idle-media" -q
echo "[settings.host.gate] PASS"
