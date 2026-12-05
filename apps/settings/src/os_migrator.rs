// SPDX-License-Identifier: GPL-3.0-only
//! Tatami 1-Click Switcher Importer (Omarchy / Hyprland / Linux / macOS dotfiles & bookmarks).
//!
//! Pure `no_std` + `alloc` module (host-tested via `scripts/settings_host_gate.sh`
//! and `rustc --edition=2021 --test -D warnings apps/settings/src/os_migrator.rs`).
//!
//! Imports:
//! - Omarchy / Hyprland `hyprland.conf` keybinds (`bind*`) and window rules (`windowrulev2`),
//!   automatically remapping legacy Linux/macOS apps to native SexOS apps
//!   (`firefox`/`chrome` -> `kaleidoscope`, `alacritty`/`ghostty` -> `spindle`,
//!   `nautilus`/`thunar` -> `loom`).
//! - Alacritty (TOML) and Ghostty (key=value) hex color palettes into SexOS `ProfileSync`
//!   `[theme]` settings.
//! - Chrome / Firefox Netscape Bookmark HTML exports (`<H3>` folder hierarchy + `<DT><A HREF>`).
//! - Git (`~/.gitconfig`) `[user]` / `[alias]` / `[init]` and OpenSSH (`~/.ssh/config`)
//!   `Host` / `HostName` / `User` / `Port` entries, strictly skipping private key material
//!   unless explicitly opted in.

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Silk-Shell action translated from a Hyprland / Omarchy keybind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SilkAction {
    CloseWindow,
    SwitchWorkspace(u8),
    MoveToWorkspace(u8),
    LaunchApp {
        app: String,
        args: String,
        remapped_from: Option<String>,
    },
    ToggleFloating,
    ToggleFullscreen,
    FocusDirection(String),
    Custom {
        dispatcher: String,
        params: String,
    },
}

/// One imported keybind mapped to Silk-Shell conventions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedKeybind {
    pub modifiers: Vec<String>,
    pub key: String,
    pub action: SilkAction,
    pub raw: String,
}

/// One imported Hyprland `windowrulev2` / `windowrule` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedWindowRule {
    pub rule: String,
    pub matcher_kind: String,
    pub matcher_pattern: String,
    pub remapped_app: Option<String>,
}

/// Source format detected for an imported terminal theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeFormat {
    AlacrittyToml,
    GhosttyConf,
    GenericHex,
}

/// Terminal color palette imported from Alacritty or Ghostty for SexOS `ProfileSync`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedTheme {
    pub name: String,
    pub source_format: ThemeFormat,
    pub background: Option<String>,
    pub foreground: Option<String>,
    pub accent: Option<String>,
    pub ansi: [Option<String>; 16],
    pub suggested_preset: String,
}

impl ImportedTheme {
    /// Number of populated ANSI palette slots (`0..16`).
    pub fn ansi_count(&self) -> usize {
        self.ansi.iter().filter(|slot| slot.is_some()).count()
    }

    /// Exports this theme as canonical `ProfileSection::Theme` key-value entries
    /// compatible with `apps/settings/src/profile_sync.rs`.
    pub fn to_profile_theme_entries(&self) -> BTreeMap<String, String> {
        let mut entries = BTreeMap::new();
        entries.insert(String::from("preset"), self.suggested_preset.clone());
        if let Some(ref bg) = self.background {
            entries.insert(String::from("background"), bg.clone());
        }
        if let Some(ref fg) = self.foreground {
            entries.insert(String::from("foreground"), fg.clone());
        }
        if let Some(ref acc) = self.accent {
            entries.insert(String::from("accent"), acc.clone());
        }
        for (idx, slot) in self.ansi.iter().enumerate() {
            if let Some(ref hex) = slot {
                entries.insert(format!("ansi_{}", idx), hex.clone());
            }
        }
        entries
    }

    /// Renders a `[theme]` section snippet compatible with `SettingsProfile::serialize_body`.
    pub fn to_profile_theme_section(&self) -> String {
        let entries = self.to_profile_theme_entries();
        let mut out = String::from("[theme]\n");
        for (k, v) in entries {
            out.push_str(&k);
            out.push_str(" = ");
            out.push_str(&v);
            out.push('\n');
        }
        out
    }
}

/// One bookmark imported from a Chrome / Firefox Netscape Bookmark HTML file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedBookmark {
    pub title: String,
    pub url: String,
    pub folder_path: Vec<String>,
}

/// One OpenSSH `Host` stanza imported from `~/.ssh/config`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedSshHost {
    pub host: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
}

/// Security options controlling SSH config import.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SshImportOptions {
    /// When `false` (default), `IdentityFile` paths are skipped so private key references
    /// are never imported without explicit user opt-in. Inline private key blocks are
    /// always rejected regardless of this setting.
    pub include_identity_files: bool,
}

/// Aggregated Git and SSH configuration imported from a legacy workstation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportedGitConfig {
    pub user_name: Option<String>,
    pub user_email: Option<String>,
    pub default_branch: Option<String>,
    pub aliases: BTreeMap<String, String>,
    pub ssh_hosts: Vec<ImportedSshHost>,
    pub skipped_private_keys: usize,
}

/// Structured summary of everything imported by `OsMigrator`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MigrationReport {
    pub keybinds: Vec<ImportedKeybind>,
    pub window_rules: Vec<ImportedWindowRule>,
    pub remapped_apps: BTreeMap<String, String>,
    pub theme: Option<ImportedTheme>,
    pub bookmarks: Vec<ImportedBookmark>,
    pub git_config: ImportedGitConfig,
    pub warnings: Vec<String>,
    pub skipped_lines: usize,
}

impl MigrationReport {
    pub fn total_imported_items(&self) -> usize {
        let theme_count = usize::from(self.theme.is_some());
        let git_user = usize::from(self.git_config.user_name.is_some())
            + usize::from(self.git_config.user_email.is_some());
        self.keybinds.len()
            + self.window_rules.len()
            + theme_count
            + self.bookmarks.len()
            + git_user
            + self.git_config.aliases.len()
            + self.git_config.ssh_hosts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.total_imported_items() == 0
    }

    /// Concise status line suitable for Tatami Settings UI.
    pub fn summary_line(&self) -> String {
        format!(
            "Imported {} keybinds, {} window rules, {} bookmarks, {} git aliases, {} SSH hosts (theme: {})",
            self.keybinds.len(),
            self.window_rules.len(),
            self.bookmarks.len(),
            self.git_config.aliases.len(),
            self.git_config.ssh_hosts.len(),
            self.theme
                .as_ref()
                .map(|t| t.name.as_str())
                .unwrap_or("none"),
        )
    }
}

/// 1-Click Switcher Importer for migrating Omarchy, Linux, and macOS setups into SexOS.
#[derive(Clone, Debug, Default)]
pub struct OsMigrator {
    report: MigrationReport,
    ssh_options: SshImportOptions,
}

impl OsMigrator {
    pub fn new() -> Self {
        Self {
            report: MigrationReport::default(),
            ssh_options: SshImportOptions::default(),
        }
    }

    pub fn with_ssh_options(ssh_options: SshImportOptions) -> Self {
        Self {
            report: MigrationReport::default(),
            ssh_options,
        }
    }

    pub fn report(&self) -> &MigrationReport {
        &self.report
    }

    pub fn into_report(self) -> MigrationReport {
        self.report
    }

    /// Maps a legacy Linux/macOS binary or app class name to its native SexOS equivalent.
    pub fn remap_legacy_app(bin_or_class: &str) -> Option<&'static str> {
        let base = bin_or_class
            .trim()
            .rsplit('/')
            .next()
            .unwrap_or(bin_or_class)
            .trim();
        let lower = ascii_lower(base);
        match lower.as_str() {
            "firefox"
            | "firefox-esr"
            | "chrome"
            | "google-chrome"
            | "google-chrome-stable"
            | "chromium"
            | "chromium-browser"
            | "brave"
            | "brave-browser"
            | "zen-browser" => Some("kaleidoscope"),
            "alacritty" | "ghostty" | "kitty" | "wezterm" | "foot" | "gnome-terminal"
            | "konsole" => Some("spindle"),
            "nautilus" | "thunar" | "dolphin" | "nemo" | "pcmanfm" | "org.gnome.nautilus" => {
                Some("loom")
            }
            _ => None,
        }
    }

    /// Imports Omarchy / Hyprland `hyprland.conf` keybinds (`bind*`) and window rules
    /// (`windowrulev2` / `windowrule`) into Silk-Shell equivalents.
    ///
    /// Returns the number of keybinds and window rules imported.
    pub fn import_hyprland_conf(&mut self, input: &str) -> usize {
        let mut vars: BTreeMap<String, String> = BTreeMap::new();
        let mut imported = 0usize;

        for raw_line in input.lines() {
            let line = strip_hash_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }

            // Variable definition: `$mainMod = SUPER`
            if line.starts_with('$') {
                if let Some((lhs, rhs)) = line.split_once('=') {
                    let var_name = lhs.trim();
                    let var_val = expand_hypr_vars(rhs.trim(), &vars);
                    if var_name.len() > 1 {
                        vars.insert(var_name.to_string(), var_val);
                    }
                    continue;
                }
            }

            let Some((lhs, rhs)) = line.split_once('=') else {
                continue;
            };
            let directive = lhs.trim();
            let value = expand_hypr_vars(rhs.trim(), &vars);

            if is_hypr_bind_directive(directive) {
                if let Some(kb) = self.parse_hypr_bind(&value, line) {
                    self.report.keybinds.push(kb);
                    imported += 1;
                } else {
                    self.report.skipped_lines += 1;
                }
            } else if directive.eq_ignore_ascii_case("windowrulev2")
                || directive.eq_ignore_ascii_case("windowrule")
            {
                if let Some(rule) = self.parse_hypr_window_rule(&value) {
                    self.report.window_rules.push(rule);
                    imported += 1;
                } else {
                    self.report.skipped_lines += 1;
                }
            }
        }

        imported
    }

    fn parse_hypr_bind(&mut self, value: &str, raw_line: &str) -> Option<ImportedKeybind> {
        let mut parts = value.splitn(4, ',');
        let mods_raw = parts.next()?.trim();
        let key_raw = parts.next()?.trim();
        let dispatcher_raw = parts.next()?.trim();
        let params_raw = parts.next().map(str::trim).unwrap_or("");

        if key_raw.is_empty() || dispatcher_raw.is_empty() {
            return None;
        }

        let modifiers: Vec<String> = mods_raw
            .split(|c: char| c.is_whitespace() || c == '+')
            .filter(|s| !s.is_empty())
            .map(normalize_modifier)
            .collect();

        let dispatcher_lower = ascii_lower(dispatcher_raw);
        let action = match dispatcher_lower.as_str() {
            "killactive" => SilkAction::CloseWindow,
            "togglefloating" => SilkAction::ToggleFloating,
            "fullscreen" => SilkAction::ToggleFullscreen,
            "movefocus" => SilkAction::FocusDirection(params_raw.to_string()),
            "workspace" => {
                if let Ok(ws) = params_raw.parse::<u8>() {
                    SilkAction::SwitchWorkspace(ws)
                } else {
                    SilkAction::Custom {
                        dispatcher: dispatcher_raw.to_string(),
                        params: params_raw.to_string(),
                    }
                }
            }
            "movetoworkspace" | "movetoworkspacesilent" => {
                if let Ok(ws) = params_raw.parse::<u8>() {
                    SilkAction::MoveToWorkspace(ws)
                } else {
                    SilkAction::Custom {
                        dispatcher: dispatcher_raw.to_string(),
                        params: params_raw.to_string(),
                    }
                }
            }
            "exec" | "execr" => {
                let (bin, args) = split_command_and_args(params_raw);
                if bin.is_empty() {
                    return None;
                }
                if let Some(native) = Self::remap_legacy_app(bin) {
                    let legacy_key = ascii_lower(bin.rsplit('/').next().unwrap_or(bin));
                    self.report
                        .remapped_apps
                        .insert(legacy_key, native.to_string());
                    SilkAction::LaunchApp {
                        app: native.to_string(),
                        args: args.to_string(),
                        remapped_from: Some(bin.to_string()),
                    }
                } else {
                    SilkAction::LaunchApp {
                        app: bin.to_string(),
                        args: args.to_string(),
                        remapped_from: None,
                    }
                }
            }
            _ => SilkAction::Custom {
                dispatcher: dispatcher_raw.to_string(),
                params: params_raw.to_string(),
            },
        };

        Some(ImportedKeybind {
            modifiers,
            key: key_raw.to_string(),
            action,
            raw: raw_line.to_string(),
        })
    }

    fn parse_hypr_window_rule(&mut self, value: &str) -> Option<ImportedWindowRule> {
        let (rule_part, matcher_part) = value.split_once(',')?;
        let rule = rule_part.trim();
        let matcher = matcher_part.trim();
        if rule.is_empty() || matcher.is_empty() {
            return None;
        }

        let (matcher_kind, matcher_pattern) = if let Some((kind, pat)) = matcher.split_once(':') {
            (kind.trim().to_string(), pat.trim().to_string())
        } else {
            (String::from("raw"), matcher.to_string())
        };

        let cleaned_class = matcher_pattern
            .trim_start_matches('^')
            .trim_end_matches('$')
            .trim_start_matches('(')
            .trim_end_matches(')');

        let remapped_app = Self::remap_legacy_app(cleaned_class).map(|native| {
            self.report
                .remapped_apps
                .insert(ascii_lower(cleaned_class), native.to_string());
            native.to_string()
        });

        Some(ImportedWindowRule {
            rule: rule.to_string(),
            matcher_kind,
            matcher_pattern,
            remapped_app,
        })
    }

    /// Imports an Alacritty (TOML) or Ghostty (key=value) terminal theme into SexOS
    /// `ProfileSync` theme settings.
    ///
    /// Returns `true` if at least one valid hex color was imported.
    pub fn import_terminal_theme(&mut self, name: &str, input: &str) -> bool {
        let mut format_detected = ThemeFormat::GenericHex;
        let mut section = String::new();
        let mut background: Option<String> = None;
        let mut foreground: Option<String> = None;
        let mut explicit_accent: Option<String> = None;
        let mut cursor_color: Option<String> = None;
        let mut selection_bg: Option<String> = None;
        let mut ansi: [Option<String>; 16] = Default::default();

        for raw_line in input.lines() {
            let line = strip_hash_comment_preserving_hex(raw_line).trim();
            if line.is_empty() {
                continue;
            }

            if line.starts_with('[') && line.ends_with(']') {
                section = ascii_lower(line[1..line.len() - 1].trim());
                if section.starts_with("colors") {
                    format_detected = ThemeFormat::AlacrittyToml;
                }
                continue;
            }

            let Some((lhs, rhs)) = line.split_once('=') else {
                continue;
            };
            let key = ascii_lower(lhs.trim());
            let val_raw = strip_quotes(rhs.trim());

            // Ghostty `palette = N=#rrggbb`
            if key == "palette" {
                format_detected = ThemeFormat::GhosttyConf;
                if let Some((idx_str, color_str)) = val_raw.split_once('=') {
                    if let Ok(idx) = idx_str.trim().parse::<usize>() {
                        if idx < 16 {
                            if let Some(hex) = normalize_hex_color(color_str) {
                                ansi[idx] = Some(hex);
                            }
                        }
                    }
                }
                continue;
            }

            if key == "cursor-color" || key == "selection-background" || key == "selection-foreground"
            {
                format_detected = ThemeFormat::GhosttyConf;
            }

            let Some(hex) = normalize_hex_color(val_raw) else {
                continue;
            };

            match (section.as_str(), key.as_str()) {
                ("", "background") | ("colors.primary", "background") => background = Some(hex),
                ("", "foreground") | ("colors.primary", "foreground") => foreground = Some(hex),
                ("", "accent") | ("colors.primary", "accent") => explicit_accent = Some(hex),
                ("", "cursor-color") | ("colors.cursor", "cursor") => cursor_color = Some(hex),
                ("", "selection-background") | ("colors.selection", "background") => {
                    selection_bg = Some(hex)
                }
                ("colors.normal", name_key) => {
                    if let Some(idx) = ansi_color_name_index(name_key) {
                        ansi[idx] = Some(hex);
                    }
                }
                ("colors.bright", name_key) => {
                    if let Some(idx) = ansi_color_name_index(name_key) {
                        ansi[idx + 8] = Some(hex);
                    }
                }
                (_, other) => {
                    if let Some(num) = other
                        .strip_prefix("color")
                        .or_else(|| other.strip_prefix("ansi_"))
                    {
                        if let Ok(idx) = num.parse::<usize>() {
                            if idx < 16 {
                                ansi[idx] = Some(hex);
                            }
                        }
                    }
                }
            }
        }

        let has_any = background.is_some()
            || foreground.is_some()
            || explicit_accent.is_some()
            || ansi.iter().any(Option::is_some);
        if !has_any {
            return false;
        }

        let accent = explicit_accent
            .or(cursor_color)
            .or_else(|| ansi[4].clone())
            .or_else(|| ansi[5].clone())
            .or(selection_bg);

        let suggested_preset = background
            .as_deref()
            .map(suggest_weft_preset)
            .unwrap_or("noir")
            .to_string();

        self.report.theme = Some(ImportedTheme {
            name: if name.trim().is_empty() {
                String::from("Imported Theme")
            } else {
                name.trim().to_string()
            },
            source_format: format_detected,
            background,
            foreground,
            accent,
            ansi,
            suggested_preset,
        });
        true
    }

    /// Imports Chrome / Firefox Netscape Bookmark HTML (`<H3>` folders and `<DT><A HREF="...">Title</A>`).
    ///
    /// Returns the number of bookmarks imported.
    pub fn import_netscape_bookmarks_html(&mut self, html: &str) -> usize {
        let mut folder_stack: Vec<String> = Vec::new();
        let mut pending_folder: Option<String> = None;
        let mut imported = 0usize;
        let mut cursor = 0usize;
        let bytes = html.as_bytes();

        while cursor < bytes.len() {
            let Some(rel_lt) = html[cursor..].find('<') else {
                break;
            };
            let tag_start = cursor + rel_lt;
            let Some(rel_gt) = html[tag_start..].find('>') else {
                break;
            };
            let tag_end = tag_start + rel_gt;
            let tag_inner = html[tag_start + 1..tag_end].trim();
            cursor = tag_end + 1;

            if tag_inner.is_empty() || tag_inner.starts_with('!') {
                continue;
            }

            let tag_name = extract_tag_name(tag_inner);
            if tag_name.eq_ignore_ascii_case("dl") {
                if let Some(folder) = pending_folder.take() {
                    folder_stack.push(folder);
                }
            } else if tag_name.eq_ignore_ascii_case("/dl") {
                pending_folder = None;
                folder_stack.pop();
            } else if tag_name.eq_ignore_ascii_case("h3") {
                if let Some((text, next_pos)) = read_until_closing_tag(html, cursor, "h3") {
                    let folder_name = decode_html_entities(text.trim());
                    if !folder_name.is_empty() {
                        pending_folder = Some(folder_name);
                    }
                    cursor = next_pos;
                }
            } else if tag_name.eq_ignore_ascii_case("a") {
                let href = extract_html_attr(tag_inner, "href");
                if let Some((text, next_pos)) = read_until_closing_tag(html, cursor, "a") {
                    cursor = next_pos;
                    if let Some(raw_url) = href {
                        let url = decode_html_entities(raw_url.trim());
                        let lower_url = ascii_lower(&url);
                        if url.is_empty() || lower_url.starts_with("javascript:") {
                            self.report
                                .warnings
                                .push(String::from("Skipped non-navigable bookmark URL."));
                            self.report.skipped_lines += 1;
                            continue;
                        }
                        let title = decode_html_entities(text.trim());
                        self.report.bookmarks.push(ImportedBookmark {
                            title: if title.is_empty() { url.clone() } else { title },
                            url,
                            folder_path: folder_stack.clone(),
                        });
                        imported += 1;
                    }
                }
            }
        }

        imported
    }

    /// Imports `[user]` (`name`, `email`), `[init]` (`defaultBranch`), and `[alias]` entries
    /// from a `.gitconfig` file.
    pub fn import_gitconfig(&mut self, input: &str) -> bool {
        let mut section = String::new();
        let mut changed = false;

        for raw_line in input.lines() {
            let line = strip_git_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                let inner = line[1..line.len() - 1].trim();
                // Keep primary section name (ignore subsection quotes like `[url "..."]`)
                let primary = inner.split_whitespace().next().unwrap_or("");
                section = ascii_lower(primary);
                continue;
            }
            let Some((lhs, rhs)) = line.split_once('=') else {
                continue;
            };
            let key = lhs.trim();
            let val = strip_quotes(rhs.trim());
            if key.is_empty() || val.is_empty() {
                continue;
            }

            match section.as_str() {
                "user" => {
                    if key.eq_ignore_ascii_case("name") {
                        self.report.git_config.user_name = Some(val.to_string());
                        changed = true;
                    } else if key.eq_ignore_ascii_case("email") {
                        self.report.git_config.user_email = Some(val.to_string());
                        changed = true;
                    }
                }
                "init" => {
                    if key.eq_ignore_ascii_case("defaultbranch") {
                        self.report.git_config.default_branch = Some(val.to_string());
                        changed = true;
                    }
                }
                "alias" => {
                    self.report
                        .git_config
                        .aliases
                        .insert(key.to_string(), val.to_string());
                    changed = true;
                }
                _ => {}
            }
        }

        changed
    }

    /// Imports OpenSSH `Host`, `HostName`, `User`, and `Port` entries from `~/.ssh/config`.
    ///
    /// Strictly skips inline private key blocks (always) and `IdentityFile` entries unless
    /// `SshImportOptions::include_identity_files` is explicitly enabled.
    pub fn import_ssh_config(&mut self, input: &str) -> usize {
        let mut current_hosts: Vec<ImportedSshHost> = Vec::new();
        let mut imported = 0usize;
        let mut in_private_key_block = false;

        for raw_line in input.lines() {
            let trimmed = raw_line.trim();

            // Always block inline private key PEM / OpenSSH material.
            if trimmed.starts_with("-----BEGIN") && trimmed.contains("PRIVATE KEY") {
                in_private_key_block = true;
                self.report.git_config.skipped_private_keys += 1;
                self.report
                    .warnings
                    .push(String::from("Skipped inline private key material during SSH import."));
                continue;
            }
            if in_private_key_block {
                if trimmed.starts_with("-----END") && trimmed.contains("PRIVATE KEY") {
                    in_private_key_block = false;
                }
                continue;
            }

            let line = strip_hash_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }

            let Some((directive, value)) = split_ssh_kv(line) else {
                continue;
            };
            let key = ascii_lower(directive);

            if key == "host" {
                imported += flush_ssh_hosts(&mut current_hosts, &mut self.report.git_config.ssh_hosts);
                for pat in value.split_whitespace() {
                    if pat == "*" || pat.contains('*') || pat.contains('?') {
                        continue;
                    }
                    current_hosts.push(ImportedSshHost {
                        host: pat.to_string(),
                        hostname: None,
                        user: None,
                        port: None,
                        identity_file: None,
                    });
                }
                continue;
            }

            if current_hosts.is_empty() {
                continue;
            }

            match key.as_str() {
                "hostname" => {
                    let v = strip_quotes(value);
                    for h in &mut current_hosts {
                        h.hostname = Some(v.to_string());
                    }
                }
                "user" => {
                    let v = strip_quotes(value);
                    for h in &mut current_hosts {
                        h.user = Some(v.to_string());
                    }
                }
                "port" => {
                    if let Ok(port) = strip_quotes(value).parse::<u16>() {
                        for h in &mut current_hosts {
                            h.port = Some(port);
                        }
                    }
                }
                "identityfile" => {
                    if self.ssh_options.include_identity_files {
                        let v = strip_quotes(value);
                        for h in &mut current_hosts {
                            h.identity_file = Some(v.to_string());
                        }
                    } else {
                        self.report.git_config.skipped_private_keys += 1;
                        self.report.warnings.push(String::from(
                            "Skipped SSH IdentityFile (private key opt-in disabled).",
                        ));
                    }
                }
                _ => {}
            }
        }

        imported += flush_ssh_hosts(&mut current_hosts, &mut self.report.git_config.ssh_hosts);
        imported
    }
}

fn flush_ssh_hosts(pending: &mut Vec<ImportedSshHost>, out: &mut Vec<ImportedSshHost>) -> usize {
    let mut added = 0usize;
    for host in pending.drain(..) {
        out.push(host);
        added += 1;
    }
    added
}

fn is_hypr_bind_directive(directive: &str) -> bool {
    let lower = ascii_lower(directive);
    matches!(
        lower.as_str(),
        "bind" | "binde" | "bindl" | "bindm" | "bindr" | "bindel" | "bindle"
    )
}

fn normalize_modifier(raw: &str) -> String {
    let lower = ascii_lower(raw.trim());
    match lower.as_str() {
        "super" | "mod4" | "win" | "meta" | "cmd" | "command" => String::from("SUPER"),
        "shift" => String::from("SHIFT"),
        "ctrl" | "control" => String::from("CTRL"),
        "alt" | "mod1" | "opt" | "option" => String::from("ALT"),
        _ => raw.trim().to_ascii_uppercase(),
    }
}

fn expand_hypr_vars(input: &str, vars: &BTreeMap<String, String>) -> String {
    let mut out = input.to_string();
    // Iterate longest variable names first so `$mainMod` expands before `$main`.
    let mut keys: Vec<&String> = vars.keys().collect();
    keys.sort_by(|a, b| b.len().cmp(&a.len()));
    for k in keys {
        if let Some(v) = vars.get(k) {
            if out.contains(k.as_str()) {
                out = out.replace(k.as_str(), v.as_str());
            }
        }
    }
    out
}

fn split_command_and_args(cmd: &str) -> (&str, &str) {
    let trimmed = cmd.trim();
    if let Some(pos) = trimmed.find(char::is_whitespace) {
        (&trimmed[..pos], trimmed[pos..].trim())
    } else {
        (trimmed, "")
    }
}

fn strip_hash_comment(line: &str) -> &str {
    match line.find('#') {
        Some(idx) => &line[..idx],
        None => line,
    }
}

/// Strips `#` comments while preserving `#rrggbb` hex literals inside quotes or after `=`.
fn strip_hash_comment_preserving_hex(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'#' if !in_single && !in_double => {
                // Treat `#` as hex color if followed by 3 or 6 hex digits and preceded by `=` or whitespace after `=`.
                let rest = &line[i + 1..];
                let hex_len = rest
                    .bytes()
                    .take_while(|c| c.is_ascii_hexdigit())
                    .count();
                let is_hex_value = (hex_len == 6 || hex_len == 3)
                    && line[..i].contains('=')
                    && rest.as_bytes().get(hex_len).is_none_or(|c| {
                        c.is_ascii_whitespace() || *c == b',' || *c == b';' || *c == b'#'
                    });
                if !is_hex_value {
                    return &line[..i];
                }
            }
            _ => {}
        }
        i += 1;
    }
    line
}

fn strip_git_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_double = false;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'"' {
            in_double = !in_double;
        } else if !in_double && (b == b'#' || b == b';') {
            return &line[..i];
        }
    }
    line
}

fn strip_quotes(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

fn ascii_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        out.push(ch.to_ascii_lowercase());
    }
    out
}

fn normalize_hex_color(raw: &str) -> Option<String> {
    let t = strip_quotes(raw).trim();
    let hex = t
        .strip_prefix('#')
        .or_else(|| t.strip_prefix("0x"))
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(format!("#{}", ascii_lower(hex)));
    }
    if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = String::with_capacity(7);
        out.push('#');
        for b in hex.bytes() {
            let c = (b as char).to_ascii_lowercase();
            out.push(c);
            out.push(c);
        }
        return Some(out);
    }
    None
}

fn parse_rgb(hex: &str) -> Option<(i32, i32, i32)> {
    let h = hex.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let r = i32::from_str_radix(&h[0..2], 16).ok()?;
    let g = i32::from_str_radix(&h[2..4], 16).ok()?;
    let b = i32::from_str_radix(&h[4..6], 16).ok()?;
    Some((r, g, b))
}

/// Maps an imported background hex color to the closest curated Weft preset slug
/// (`noir`, `alabaster`, `nord`, `tokyo-night`, `rose-pine`) using integer RGB distance.
fn suggest_weft_preset(bg_hex: &str) -> &'static str {
    const PRESETS: [(&str, (i32, i32, i32)); 5] = [
        ("noir", (0x11, 0x11, 0x14)),
        ("alabaster", (0xf5, 0xf5, 0xf7)),
        ("nord", (0x2e, 0x34, 0x40)),
        ("tokyo-night", (0x1a, 0x1b, 0x26)),
        ("rose-pine", (0x19, 0x17, 0x24)),
    ];
    let Some((r, g, b)) = parse_rgb(bg_hex) else {
        return "noir";
    };
    let mut best_slug = "noir";
    let mut best_dist = i32::MAX;
    for &(slug, (pr, pg, pb)) in &PRESETS {
        let dr = r - pr;
        let dg = g - pg;
        let db = b - pb;
        let dist = dr * dr + dg * dg + db * db;
        if dist < best_dist {
            best_dist = dist;
            best_slug = slug;
        }
    }
    best_slug
}

fn ansi_color_name_index(name: &str) -> Option<usize> {
    match name {
        "black" => Some(0),
        "red" => Some(1),
        "green" => Some(2),
        "yellow" => Some(3),
        "blue" => Some(4),
        "magenta" => Some(5),
        "cyan" => Some(6),
        "white" => Some(7),
        _ => None,
    }
}

fn extract_tag_name(tag_inner: &str) -> &str {
    tag_inner
        .split(|c: char| c.is_whitespace() || c == '/')
        .next()
        .map(|s| {
            if tag_inner.starts_with('/') {
                tag_inner.split_whitespace().next().unwrap_or(s)
            } else {
                s
            }
        })
        .unwrap_or("")
}

fn extract_html_attr<'a>(tag_inner: &'a str, attr_name: &str) -> Option<&'a str> {
    let lower = ascii_lower(tag_inner);
    let needle = format!("{}=", ascii_lower(attr_name));
    let pos = lower.find(&needle)?;
    let rest = tag_inner[pos + needle.len()..].trim_start();
    if let Some(after_q) = rest.strip_prefix('"') {
        let end = after_q.find('"')?;
        Some(&after_q[..end])
    } else if let Some(after_q) = rest.strip_prefix('\'') {
        let end = after_q.find('\'')?;
        Some(&after_q[..end])
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>')
            .unwrap_or(rest.len());
        Some(&rest[..end])
    }
}

fn read_until_closing_tag<'a>(html: &'a str, start: usize, tag: &str) -> Option<(&'a str, usize)> {
    let lower_rest = ascii_lower(&html[start..]);
    let close_needle = format!("</{}", ascii_lower(tag));
    let rel_close = lower_rest.find(&close_needle)?;
    let text = &html[start..start + rel_close];
    let after_open = start + rel_close + close_needle.len();
    let rel_gt = html[after_open..].find('>')?;
    Some((text, after_open + rel_gt + 1))
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

fn split_ssh_kv(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    let eq_pos = trimmed.find('=');
    let ws_pos = trimmed.find(char::is_whitespace);
    let split_at = match (eq_pos, ws_pos) {
        (Some(e), Some(w)) => e.min(w),
        (Some(e), None) => e,
        (None, Some(w)) => w,
        (None, None) => return None,
    };
    let key = trimmed[..split_at].trim();
    let rest = trimmed[split_at + 1..].trim_start_matches([' ', '\t', '=']).trim();
    if key.is_empty() || rest.is_empty() {
        return None;
    }
    Some((key, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyprland_binds_windowrules_and_app_remapping() {
        let conf = r#"
# Omarchy / Hyprland sample config
$mainMod = SUPER
$terminal = ghostty
$browser = firefox
$files = nautilus

bind = $mainMod, Q, killactive
bind = $mainMod, 1, workspace, 1
bind = $mainMod SHIFT, 3, movetoworkspace, 3
bind = $mainMod, Return, exec, $terminal
bind = $mainMod, B, exec, $browser --new-window
bind = $mainMod, E, exec, $files /home/alice
bind = $mainMod, C, exec, /usr/bin/chrome
bind = $mainMod, T, exec, alacritty -e tmux
bind = $mainMod, F, exec, thunar
bind = $mainMod, V, togglefloating
windowrulev2 = float, class:^(pavucontrol)$
windowrulev2 = workspace 2, class:^(firefox)$
"#;

        let mut migrator = OsMigrator::new();
        let count = migrator.import_hyprland_conf(conf);
        assert_eq!(count, 12);

        let report = migrator.report();
        assert_eq!(report.keybinds.len(), 10);
        assert_eq!(report.window_rules.len(), 2);

        assert_eq!(report.keybinds[0].modifiers, vec!["SUPER"]);
        assert_eq!(report.keybinds[0].key, "Q");
        assert_eq!(report.keybinds[0].action, SilkAction::CloseWindow);

        assert_eq!(report.keybinds[1].action, SilkAction::SwitchWorkspace(1));
        assert_eq!(report.keybinds[2].modifiers, vec!["SUPER", "SHIFT"]);
        assert_eq!(report.keybinds[2].action, SilkAction::MoveToWorkspace(3));

        // Legacy app remapping checks
        assert_eq!(
            report.keybinds[3].action,
            SilkAction::LaunchApp {
                app: String::from("spindle"),
                args: String::new(),
                remapped_from: Some(String::from("ghostty")),
            }
        );
        assert_eq!(
            report.keybinds[4].action,
            SilkAction::LaunchApp {
                app: String::from("kaleidoscope"),
                args: String::from("--new-window"),
                remapped_from: Some(String::from("firefox")),
            }
        );
        assert_eq!(
            report.keybinds[5].action,
            SilkAction::LaunchApp {
                app: String::from("loom"),
                args: String::from("/home/alice"),
                remapped_from: Some(String::from("nautilus")),
            }
        );
        assert_eq!(
            report.keybinds[6].action,
            SilkAction::LaunchApp {
                app: String::from("kaleidoscope"),
                args: String::new(),
                remapped_from: Some(String::from("/usr/bin/chrome")),
            }
        );
        assert_eq!(
            report.keybinds[7].action,
            SilkAction::LaunchApp {
                app: String::from("spindle"),
                args: String::from("-e tmux"),
                remapped_from: Some(String::from("alacritty")),
            }
        );
        assert_eq!(
            report.keybinds[8].action,
            SilkAction::LaunchApp {
                app: String::from("loom"),
                args: String::new(),
                remapped_from: Some(String::from("thunar")),
            }
        );
        assert_eq!(report.keybinds[9].action, SilkAction::ToggleFloating);

        // Window rules
        assert_eq!(report.window_rules[0].rule, "float");
        assert_eq!(report.window_rules[0].matcher_kind, "class");
        assert_eq!(report.window_rules[0].matcher_pattern, "^(pavucontrol)$");
        assert_eq!(report.window_rules[0].remapped_app, None);

        assert_eq!(report.window_rules[1].rule, "workspace 2");
        assert_eq!(
            report.window_rules[1].remapped_app.as_deref(),
            Some("kaleidoscope")
        );

        assert_eq!(report.remapped_apps.get("firefox").map(String::as_str), Some("kaleidoscope"));
        assert_eq!(report.remapped_apps.get("chrome").map(String::as_str), Some("kaleidoscope"));
        assert_eq!(report.remapped_apps.get("ghostty").map(String::as_str), Some("spindle"));
        assert_eq!(report.remapped_apps.get("alacritty").map(String::as_str), Some("spindle"));
        assert_eq!(report.remapped_apps.get("nautilus").map(String::as_str), Some("loom"));
        assert_eq!(report.remapped_apps.get("thunar").map(String::as_str), Some("loom"));
    }

    #[test]
    fn ghostty_theme_parses_hex_palette_into_profile_sync() {
        let ghostty = r#"
# Tokyo Night in Ghostty
background = #1a1b26
foreground = #c0caf5
cursor-color = #7aa2f7
palette = 0=#15161e
palette = 1=#f7768e
palette = 2=#9ece6a
palette = 3=#e0af68
palette = 4=#7aa2f7
palette = 5=#bb9af7
palette = 6=#7dcfff
palette = 7=#a9b1d6
palette = 8=#414868
palette = 15=#c0caf5
"#;

        let mut migrator = OsMigrator::new();
        assert!(migrator.import_terminal_theme("Tokyo Night", ghostty));
        let theme = migrator.report().theme.as_ref().expect("theme present");
        assert_eq!(theme.source_format, ThemeFormat::GhosttyConf);
        assert_eq!(theme.background.as_deref(), Some("#1a1b26"));
        assert_eq!(theme.foreground.as_deref(), Some("#c0caf5"));
        assert_eq!(theme.accent.as_deref(), Some("#7aa2f7"));
        assert_eq!(theme.suggested_preset, "tokyo-night");
        assert_eq!(theme.ansi_count(), 10);
        assert_eq!(theme.ansi[1].as_deref(), Some("#f7768e"));
        assert_eq!(theme.ansi[15].as_deref(), Some("#c0caf5"));

        let entries = theme.to_profile_theme_entries();
        assert_eq!(entries.get("preset").map(String::as_str), Some("tokyo-night"));
        assert_eq!(entries.get("background").map(String::as_str), Some("#1a1b26"));
        assert_eq!(entries.get("accent").map(String::as_str), Some("#7aa2f7"));
        assert_eq!(entries.get("ansi_0").map(String::as_str), Some("#15161e"));
        assert!(theme.to_profile_theme_section().starts_with("[theme]\n"));
    }

    #[test]
    fn alacritty_toml_theme_parses_all_16_ansi_colors() {
        let alacritty = r##"
[colors.primary]
background = "#2E3440"
foreground = "#D8DEE9"

[colors.normal]
black   = "0x3B4252"
red     = "#BF616A"
green   = "#A3BE8C"
yellow  = "#EBCB8B"
blue    = "#81A1C1"
magenta = "#B48EAD"
cyan    = "#88C0D0"
white   = "#E5E9F0"

[colors.bright]
black   = "#4C566A"
red     = "#BF616A"
green   = "#A3BE8C"
yellow  = "#EBCB8B"
blue    = "#81A1C1"
magenta = "#B48EAD"
cyan    = "#8FBCBB"
white   = "#ECEFF4"
"##;

        let mut migrator = OsMigrator::new();
        assert!(migrator.import_terminal_theme("Nord", alacritty));
        let theme = migrator.report().theme.as_ref().expect("theme present");
        assert_eq!(theme.source_format, ThemeFormat::AlacrittyToml);
        assert_eq!(theme.background.as_deref(), Some("#2e3440"));
        assert_eq!(theme.foreground.as_deref(), Some("#d8dee9"));
        assert_eq!(theme.accent.as_deref(), Some("#81a1c1"));
        assert_eq!(theme.suggested_preset, "nord");
        assert_eq!(theme.ansi_count(), 16);
        assert_eq!(theme.ansi[0].as_deref(), Some("#3b4252"));
        assert_eq!(theme.ansi[14].as_deref(), Some("#8fbcbb"));
    }

    #[test]
    fn netscape_bookmarks_html_preserves_folders_and_skips_unsafe_urls() {
        let html = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<DL><p>
    <DT><H3 ADD_DATE="1700000000">Bookmarks Bar</H3>
    <DL><p>
        <DT><A HREF="https://sexos.dev" ADD_DATE="1700000001">SexOS &amp; Docs</A>
        <DT><H3>Systems</H3>
        <DL><p>
            <DT><A HREF="https://doc.rust-lang.org/std/">Rust Docs</A>
            <DT><A HREF="javascript:alert(1)">Bad Bookmarklet</A>
        </DL><p>
    </DL><p>
    <DT><A HREF="https://example.org/notes">Root Note</A>
</DL><p>
"#;

        let mut migrator = OsMigrator::new();
        let n = migrator.import_netscape_bookmarks_html(html);
        assert_eq!(n, 3);

        let bms = &migrator.report().bookmarks;
        assert_eq!(bms[0].title, "SexOS & Docs");
        assert_eq!(bms[0].url, "https://sexos.dev");
        assert_eq!(bms[0].folder_path, vec!["Bookmarks Bar"]);

        assert_eq!(bms[1].title, "Rust Docs");
        assert_eq!(bms[1].url, "https://doc.rust-lang.org/std/");
        assert_eq!(bms[1].folder_path, vec!["Bookmarks Bar", "Systems"]);

        assert_eq!(bms[2].title, "Root Note");
        assert_eq!(bms[2].url, "https://example.org/notes");
        assert!(bms[2].folder_path.is_empty());

        assert_eq!(migrator.report().skipped_lines, 1);
    }

    #[test]
    fn gitconfig_and_ssh_config_import_with_private_key_guard() {
        let gitconfig = r#"
[user]
    name = Alice Lovelace
    email = alice@sexos.dev

[init]
    defaultBranch = main

[alias]
    st = status -sb
    co = checkout
    lg = "log --oneline --graph"
"#;

        let ssh_config = r#"
Host *
    ServerAliveInterval 60

Host buildbox
    HostName 10.0.0.42
    User builder
    Port 2222
    IdentityFile ~/.ssh/id_ed25519

-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmU=
-----END OPENSSH PRIVATE KEY-----

Host git.sexos.dev
    HostName git.sexos.dev
    User git
"#;

        // Default mode: IdentityFile and inline private key are strictly skipped.
        let mut migrator = OsMigrator::new();
        assert!(migrator.import_gitconfig(gitconfig));
        assert_eq!(migrator.import_ssh_config(ssh_config), 2);

        let git = &migrator.report().git_config;
        assert_eq!(git.user_name.as_deref(), Some("Alice Lovelace"));
        assert_eq!(git.user_email.as_deref(), Some("alice@sexos.dev"));
        assert_eq!(git.default_branch.as_deref(), Some("main"));
        assert_eq!(git.aliases.get("st").map(String::as_str), Some("status -sb"));
        assert_eq!(
            git.aliases.get("lg").map(String::as_str),
            Some("log --oneline --graph")
        );

        assert_eq!(git.ssh_hosts.len(), 2);
        assert_eq!(git.ssh_hosts[0].host, "buildbox");
        assert_eq!(git.ssh_hosts[0].hostname.as_deref(), Some("10.0.0.42"));
        assert_eq!(git.ssh_hosts[0].user.as_deref(), Some("builder"));
        assert_eq!(git.ssh_hosts[0].port, Some(2222));
        assert_eq!(git.ssh_hosts[0].identity_file, None);
        assert_eq!(git.ssh_hosts[1].host, "git.sexos.dev");
        assert_eq!(git.skipped_private_keys, 2);

        // Explicit opt-in allows IdentityFile paths, while still rejecting inline private keys.
        let mut opted_in = OsMigrator::with_ssh_options(SshImportOptions {
            include_identity_files: true,
        });
        assert_eq!(opted_in.import_ssh_config(ssh_config), 2);
        assert_eq!(
            opted_in.report().git_config.ssh_hosts[0]
                .identity_file
                .as_deref(),
            Some("~/.ssh/id_ed25519")
        );
        assert_eq!(opted_in.report().git_config.skipped_private_keys, 1);
    }

    #[test]
    fn migration_report_summary_aggregates_all_sources() {
        let mut migrator = OsMigrator::new();
        assert!(migrator.report().is_empty());
        migrator.import_hyprland_conf("bind = SUPER, Q, killactive\n");
        migrator.import_terminal_theme("Noir", "background = #111114\nforeground = #eeeeee\n");
        migrator.import_netscape_bookmarks_html(
            r#"<DT><A HREF="https://sexos.dev">SexOS</A>"#,
        );
        migrator.import_gitconfig("[user]\nname = Bob\n[alias]\nci = commit\n");
        migrator.import_ssh_config("Host dev\n  HostName 127.0.0.1\n  User bob\n");

        let report = migrator.into_report();
        assert!(!report.is_empty());
        assert_eq!(report.total_imported_items(), 6);
        let summary = report.summary_line();
        assert!(summary.contains("1 keybinds"));
        assert!(summary.contains("1 bookmarks"));
        assert!(summary.contains("1 git aliases"));
        assert!(summary.contains("1 SSH hosts"));
        assert!(summary.contains("theme: Noir"));
    }
}
