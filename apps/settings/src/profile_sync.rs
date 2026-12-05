// SPDX-License-Identifier: GPL-3.0-only
//! Atomic settings profile synchronization, semantic diffing, preset switching,
//! and rollback snapshot stack for Tatami Settings.
//!
//! Pure `no_std` + `alloc` module (host-tested via `scripts/settings_host_gate.sh`
//! and `rustc --edition 2021 --test apps/settings/src/profile_sync.rs`).

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Header magic identifying an atomic Tatami settings profile payload.
pub const PROFILE_MAGIC: &str = "# tatami-profile v1";

/// Default maximum number of rollback snapshots kept in memory.
pub const DEFAULT_MAX_SNAPSHOTS: usize = 16;

/// Canonical settings profile sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProfileSection {
    Display,
    Audio,
    Input,
    Theme,
    Power,
    Collar,
    A11y,
}

impl ProfileSection {
    pub const ALL: [ProfileSection; 7] = [
        ProfileSection::Display,
        ProfileSection::Audio,
        ProfileSection::Input,
        ProfileSection::Theme,
        ProfileSection::Power,
        ProfileSection::Collar,
        ProfileSection::A11y,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ProfileSection::Display => "display",
            ProfileSection::Audio => "audio",
            ProfileSection::Input => "input",
            ProfileSection::Theme => "theme",
            ProfileSection::Power => "power",
            ProfileSection::Collar => "collar",
            ProfileSection::A11y => "a11y",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            ProfileSection::Display => "Display",
            ProfileSection::Audio => "Audio",
            ProfileSection::Input => "Input",
            ProfileSection::Theme => "Theme",
            ProfileSection::Power => "Power",
            ProfileSection::Collar => "Collar",
            ProfileSection::A11y => "Accessibility",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.eq_ignore_ascii_case("display") {
            Some(ProfileSection::Display)
        } else if s.eq_ignore_ascii_case("audio") {
            Some(ProfileSection::Audio)
        } else if s.eq_ignore_ascii_case("input") {
            Some(ProfileSection::Input)
        } else if s.eq_ignore_ascii_case("theme") {
            Some(ProfileSection::Theme)
        } else if s.eq_ignore_ascii_case("power") {
            Some(ProfileSection::Power)
        } else if s.eq_ignore_ascii_case("collar") {
            Some(ProfileSection::Collar)
        } else if s.eq_ignore_ascii_case("a11y") || s.eq_ignore_ascii_case("accessibility") {
            Some(ProfileSection::A11y)
        } else {
            None
        }
    }
}

/// Errors produced during atomic settings profile deserialization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileParseError {
    EmptyInput,
    MissingMagicHeader,
    MalformedHeader(usize),
    UnknownSection { line: usize, section: String },
    KeyOutsideSection(usize),
    MalformedKeyValue(usize),
    ChecksumMismatch { expected: u64, actual: u64 },
}

/// Complete settings profile organized by canonical sections and sorted key=value pairs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsProfile {
    pub name: String,
    pub revision: u64,
    pub sections: BTreeMap<ProfileSection, BTreeMap<String, String>>,
}

impl SettingsProfile {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            revision: 1,
            sections: BTreeMap::new(),
        }
    }

    pub fn set(
        &mut self,
        section: ProfileSection,
        key: impl Into<String>,
        value: impl Into<String>,
    ) {
        self.sections
            .entry(section)
            .or_default()
            .insert(key.into(), value.into());
    }

    pub fn get(&self, section: ProfileSection, key: &str) -> Option<&str> {
        self.sections
            .get(&section)
            .and_then(|m| m.get(key))
            .map(String::as_str)
    }

    pub fn remove(&mut self, section: ProfileSection, key: &str) -> Option<String> {
        let removed = self.sections.get_mut(&section).and_then(|m| m.remove(key));
        if self.sections.get(&section).is_some_and(BTreeMap::is_empty) {
            self.sections.remove(&section);
        }
        removed
    }

    pub fn entry_count(&self) -> usize {
        self.sections.values().map(BTreeMap::len).sum()
    }

    /// Deterministic canonical body (sections + `key = value` lines) used for atomic
    /// integrity hashing and serialization.
    pub fn serialize_body(&self) -> String {
        let mut out = String::new();
        for section in ProfileSection::ALL {
            if let Some(entries) = self.sections.get(&section) {
                if entries.is_empty() {
                    continue;
                }
                out.push('[');
                out.push_str(section.as_str());
                out.push_str("]\n");
                for (k, v) in entries {
                    out.push_str(k);
                    out.push_str(" = ");
                    out.push_str(&escape_value(v));
                    out.push('\n');
                }
            }
        }
        out
    }

    /// 64-bit FNV-1a checksum of the profile metadata and canonical body.
    pub fn checksum(&self) -> u64 {
        let body = self.serialize_body();
        compute_checksum(&self.name, self.revision, &body)
    }

    /// Serializes the entire profile atomically with header metadata and integrity checksum.
    pub fn serialize_atomic(&self) -> String {
        let body = self.serialize_body();
        let checksum = compute_checksum(&self.name, self.revision, &body);
        let mut out = String::with_capacity(body.len() + 128);
        out.push_str(PROFILE_MAGIC);
        out.push('\n');
        out.push_str("@name = ");
        out.push_str(&escape_value(&self.name));
        out.push('\n');
        out.push_str(&format!("@revision = {}\n", self.revision));
        out.push_str(&format!("@checksum = {:016x}\n", checksum));
        out.push_str(&body);
        out
    }

    /// Atomically parses and validates a serialized profile payload.
    ///
    /// Rejects partial, corrupted, or syntactically invalid payloads without mutating
    /// any live state.
    pub fn parse_atomic(input: &str) -> Result<Self, ProfileParseError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(ProfileParseError::EmptyInput);
        }

        let mut lines = input.lines().enumerate();
        let Some((_, first)) = lines.next() else {
            return Err(ProfileParseError::EmptyInput);
        };
        if first.trim() != PROFILE_MAGIC {
            return Err(ProfileParseError::MissingMagicHeader);
        }

        let mut name = String::from("Unnamed");
        let mut revision: u64 = 1;
        let mut expected_checksum: Option<u64> = None;
        let mut current_section: Option<ProfileSection> = None;
        let mut sections: BTreeMap<ProfileSection, BTreeMap<String, String>> = BTreeMap::new();

        for (idx, raw_line) in lines {
            let line_no = idx + 1;
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(meta) = line.strip_prefix('@') {
                if current_section.is_some() {
                    return Err(ProfileParseError::MalformedHeader(line_no));
                }
                let Some((k, v)) = meta.split_once('=') else {
                    return Err(ProfileParseError::MalformedHeader(line_no));
                };
                let key = k.trim();
                let val = v.trim();
                match key {
                    "name" => name = unescape_value(val),
                    "revision" => {
                        revision = val
                            .parse::<u64>()
                            .map_err(|_| ProfileParseError::MalformedHeader(line_no))?;
                    }
                    "checksum" => {
                        let parsed = u64::from_str_radix(val, 16)
                            .map_err(|_| ProfileParseError::MalformedHeader(line_no))?;
                        expected_checksum = Some(parsed);
                    }
                    _ => return Err(ProfileParseError::MalformedHeader(line_no)),
                }
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                let sec_name = &line[1..line.len() - 1];
                let Some(sec) = ProfileSection::parse(sec_name) else {
                    return Err(ProfileParseError::UnknownSection {
                        line: line_no,
                        section: sec_name.trim().to_string(),
                    });
                };
                current_section = Some(sec);
                continue;
            }
            let Some(sec) = current_section else {
                return Err(ProfileParseError::KeyOutsideSection(line_no));
            };
            let Some((k, v)) = line.split_once('=') else {
                return Err(ProfileParseError::MalformedKeyValue(line_no));
            };
            let key = k.trim();
            if key.is_empty() || key.contains(char::is_whitespace) {
                return Err(ProfileParseError::MalformedKeyValue(line_no));
            }
            let val = unescape_value(v.trim());
            sections.entry(sec).or_default().insert(key.to_string(), val);
        }

        let profile = Self {
            name,
            revision,
            sections,
        };

        if let Some(expected) = expected_checksum {
            let actual = profile.checksum();
            if expected != actual {
                return Err(ProfileParseError::ChecksumMismatch { expected, actual });
            }
        }

        Ok(profile)
    }
}

/// An added or removed key in a semantic profile diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffEntry {
    pub section: ProfileSection,
    pub key: String,
    pub value: String,
}

/// A modified key in a semantic profile diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffChange {
    pub section: ProfileSection,
    pub key: String,
    pub old_value: String,
    pub new_value: String,
}

/// Semantic diff between two `SettingsProfile` instances.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileDiff {
    pub added: Vec<DiffEntry>,
    pub removed: Vec<DiffEntry>,
    pub changed: Vec<DiffChange>,
}

impl ProfileDiff {
    /// Computes the semantic diff transforming `before` into `after`.
    pub fn compute(before: &SettingsProfile, after: &SettingsProfile) -> Self {
        let mut diff = Self::default();

        for section in ProfileSection::ALL {
            let old_map = before.sections.get(&section);
            let new_map = after.sections.get(&section);

            if let Some(old_entries) = old_map {
                for (k, old_val) in old_entries {
                    match new_map.and_then(|m| m.get(k)) {
                        None => diff.removed.push(DiffEntry {
                            section,
                            key: k.clone(),
                            value: old_val.clone(),
                        }),
                        Some(new_val) if new_val != old_val => diff.changed.push(DiffChange {
                            section,
                            key: k.clone(),
                            old_value: old_val.clone(),
                            new_value: new_val.clone(),
                        }),
                        Some(_) => {}
                    }
                }
            }

            if let Some(new_entries) = new_map {
                for (k, new_val) in new_entries {
                    let existed = old_map.is_some_and(|m| m.contains_key(k));
                    if !existed {
                        diff.added.push(DiffEntry {
                            section,
                            key: k.clone(),
                            value: new_val.clone(),
                        });
                    }
                }
            }
        }

        diff
    }

    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }

    pub fn total_changes(&self) -> usize {
        self.added.len() + self.removed.len() + self.changed.len()
    }

    /// Applies this diff forward onto `base`, producing a new profile.
    pub fn apply(&self, base: &SettingsProfile) -> SettingsProfile {
        let mut next = base.clone();
        for entry in &self.removed {
            next.remove(entry.section, &entry.key);
        }
        for entry in &self.added {
            next.set(entry.section, entry.key.clone(), entry.value.clone());
        }
        for ch in &self.changed {
            next.set(ch.section, ch.key.clone(), ch.new_value.clone());
        }
        next.revision = next.revision.saturating_add(1);
        next
    }

    /// Computes the inverse diff that reverts this diff.
    pub fn invert(&self) -> Self {
        Self {
            added: self.removed.clone(),
            removed: self.added.clone(),
            changed: self
                .changed
                .iter()
                .map(|c| DiffChange {
                    section: c.section,
                    key: c.key.clone(),
                    old_value: c.new_value.clone(),
                    new_value: c.old_value.clone(),
                })
                .collect(),
        }
    }

    /// Formats a concise human-readable diff summary.
    pub fn format_summary(&self) -> String {
        if self.is_empty() {
            return String::from("(no changes)");
        }
        let mut out = String::new();
        for e in &self.added {
            out.push_str(&format!("+ [{}] {} = {}\n", e.section.as_str(), e.key, e.value));
        }
        for e in &self.removed {
            out.push_str(&format!("- [{}] {} = {}\n", e.section.as_str(), e.key, e.value));
        }
        for c in &self.changed {
            out.push_str(&format!(
                "~ [{}] {}: {} -> {}\n",
                c.section.as_str(),
                c.key,
                c.old_value,
                c.new_value
            ));
        }
        out
    }
}

/// Built-in Tatami profile presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfilePreset {
    Workstation,
    Cinema,
    BatterySaver,
    HighContrast,
}

impl ProfilePreset {
    pub const ALL: [ProfilePreset; 4] = [
        ProfilePreset::Workstation,
        ProfilePreset::Cinema,
        ProfilePreset::BatterySaver,
        ProfilePreset::HighContrast,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ProfilePreset::Workstation => "workstation",
            ProfilePreset::Cinema => "cinema",
            ProfilePreset::BatterySaver => "battery-saver",
            ProfilePreset::HighContrast => "high-contrast",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            ProfilePreset::Workstation => "Workstation",
            ProfilePreset::Cinema => "Cinema",
            ProfilePreset::BatterySaver => "Battery Saver",
            ProfilePreset::HighContrast => "High Contrast",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            ProfilePreset::Workstation => {
                "Balanced desktop profile for daily coding, crisp typography, and scoped Collar graft prompts."
            }
            ProfilePreset::Cinema => {
                "Media-focused dark profile with disabled screen dimming, full dynamic audio, and quiet alerts."
            }
            ProfilePreset::BatterySaver => {
                "Low-power profile with reduced motion, dimmed display, and shorter idle blanking timers."
            }
            ProfilePreset::HighContrast => {
                "Maximum legibility profile with 125% UI font scale, high-contrast surfaces, and enlarged cursor."
            }
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.eq_ignore_ascii_case("workstation") {
            Some(ProfilePreset::Workstation)
        } else if s.eq_ignore_ascii_case("cinema") {
            Some(ProfilePreset::Cinema)
        } else if s.eq_ignore_ascii_case("battery-saver")
            || s.eq_ignore_ascii_case("batterysaver")
            || s.eq_ignore_ascii_case("battery_saver")
        {
            Some(ProfilePreset::BatterySaver)
        } else if s.eq_ignore_ascii_case("high-contrast")
            || s.eq_ignore_ascii_case("highcontrast")
            || s.eq_ignore_ascii_case("high_contrast")
        {
            Some(ProfilePreset::HighContrast)
        } else {
            None
        }
    }

    /// Builds a complete `SettingsProfile` populated across all 7 canonical sections.
    pub fn build_profile(self) -> SettingsProfile {
        use ProfileSection::*;
        let mut p = SettingsProfile::new(self.label());

        match self {
            ProfilePreset::Workstation => {
                p.set(Display, "scale_pct", "100");
                p.set(Display, "refresh_hz", "60");
                p.set(Display, "night_light", "false");
                p.set(Display, "brightness_pct", "80");

                p.set(Audio, "volume_pct", "75");
                p.set(Audio, "output_profile", "studio");
                p.set(Audio, "ui_chimes", "true");

                p.set(Input, "repeat_delay_ms", "400");
                p.set(Input, "repeat_rate_hz", "25");
                p.set(Input, "natural_scroll", "true");
                p.set(Input, "pointer_speed", "5");

                p.set(Theme, "preset", "noir");
                p.set(Theme, "accent", "#f43f5e");
                p.set(Theme, "animations", "true");

                p.set(Power, "mode", "balanced");
                p.set(Power, "dim_after_min", "5");
                p.set(Power, "blank_after_min", "15");
                p.set(Power, "reboot_on_hotswap", "false");

                p.set(Collar, "graft_prompt", "ask");
                p.set(Collar, "prune_confirm", "true");
                p.set(Collar, "hotswap_channel", "stable");

                p.set(A11y, "font_scale_pct", "100");
                p.set(A11y, "high_contrast", "false");
                p.set(A11y, "reduced_motion", "false");
                p.set(A11y, "color_filter", "none");
                p.set(A11y, "cursor_scale_pct", "100");
                p.set(A11y, "screen_reader", "off");
            }
            ProfilePreset::Cinema => {
                p.set(Display, "scale_pct", "100");
                p.set(Display, "refresh_hz", "60");
                p.set(Display, "night_light", "false");
                p.set(Display, "brightness_pct", "95");

                p.set(Audio, "volume_pct", "90");
                p.set(Audio, "output_profile", "cinema");
                p.set(Audio, "ui_chimes", "false");

                p.set(Input, "repeat_delay_ms", "400");
                p.set(Input, "repeat_rate_hz", "25");
                p.set(Input, "natural_scroll", "true");
                p.set(Input, "pointer_speed", "5");

                p.set(Theme, "preset", "noir");
                p.set(Theme, "accent", "#7aa2f7");
                p.set(Theme, "animations", "true");

                p.set(Power, "mode", "performance");
                p.set(Power, "dim_after_min", "0");
                p.set(Power, "blank_after_min", "0");
                p.set(Power, "reboot_on_hotswap", "false");

                p.set(Collar, "graft_prompt", "ask");
                p.set(Collar, "prune_confirm", "true");
                p.set(Collar, "hotswap_channel", "stable");

                p.set(A11y, "font_scale_pct", "100");
                p.set(A11y, "high_contrast", "false");
                p.set(A11y, "reduced_motion", "false");
                p.set(A11y, "color_filter", "none");
                p.set(A11y, "cursor_scale_pct", "100");
                p.set(A11y, "screen_reader", "off");
            }
            ProfilePreset::BatterySaver => {
                p.set(Display, "scale_pct", "100");
                p.set(Display, "refresh_hz", "60");
                p.set(Display, "night_light", "true");
                p.set(Display, "brightness_pct", "45");

                p.set(Audio, "volume_pct", "60");
                p.set(Audio, "output_profile", "eco");
                p.set(Audio, "ui_chimes", "false");

                p.set(Input, "repeat_delay_ms", "400");
                p.set(Input, "repeat_rate_hz", "20");
                p.set(Input, "natural_scroll", "true");
                p.set(Input, "pointer_speed", "5");

                p.set(Theme, "preset", "nord");
                p.set(Theme, "accent", "#88c0d0");
                p.set(Theme, "animations", "false");

                p.set(Power, "mode", "battery-saver");
                p.set(Power, "dim_after_min", "2");
                p.set(Power, "blank_after_min", "5");
                p.set(Power, "reboot_on_hotswap", "false");

                p.set(Collar, "graft_prompt", "ask");
                p.set(Collar, "prune_confirm", "true");
                p.set(Collar, "hotswap_channel", "stable");

                p.set(A11y, "font_scale_pct", "100");
                p.set(A11y, "high_contrast", "false");
                p.set(A11y, "reduced_motion", "true");
                p.set(A11y, "color_filter", "none");
                p.set(A11y, "cursor_scale_pct", "100");
                p.set(A11y, "screen_reader", "off");
            }
            ProfilePreset::HighContrast => {
                p.set(Display, "scale_pct", "125");
                p.set(Display, "refresh_hz", "60");
                p.set(Display, "night_light", "false");
                p.set(Display, "brightness_pct", "100");

                p.set(Audio, "volume_pct", "85");
                p.set(Audio, "output_profile", "clarity");
                p.set(Audio, "ui_chimes", "true");

                p.set(Input, "repeat_delay_ms", "500");
                p.set(Input, "repeat_rate_hz", "18");
                p.set(Input, "natural_scroll", "true");
                p.set(Input, "pointer_speed", "4");

                p.set(Theme, "preset", "alabaster");
                p.set(Theme, "accent", "#3d7eff");
                p.set(Theme, "animations", "false");

                p.set(Power, "mode", "balanced");
                p.set(Power, "dim_after_min", "10");
                p.set(Power, "blank_after_min", "20");
                p.set(Power, "reboot_on_hotswap", "false");

                p.set(Collar, "graft_prompt", "ask");
                p.set(Collar, "prune_confirm", "true");
                p.set(Collar, "hotswap_channel", "stable");

                p.set(A11y, "font_scale_pct", "125");
                p.set(A11y, "high_contrast", "true");
                p.set(A11y, "reduced_motion", "true");
                p.set(A11y, "color_filter", "none");
                p.set(A11y, "cursor_scale_pct", "150");
                p.set(A11y, "screen_reader", "normal");
            }
        }

        p
    }
}

/// One saved point-in-time state on the rollback snapshot stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileSnapshot {
    pub label: String,
    pub preset: Option<ProfilePreset>,
    pub profile: SettingsProfile,
}

/// Manages active settings profile state, preset switching, atomic import/apply,
/// and a bounded rollback snapshot stack.
#[derive(Clone, Debug)]
pub struct ProfileManager {
    current: SettingsProfile,
    active_preset: Option<ProfilePreset>,
    snapshots: Vec<ProfileSnapshot>,
    max_snapshots: usize,
}

impl ProfileManager {
    pub fn new(initial: SettingsProfile, max_snapshots: usize) -> Self {
        Self {
            current: initial,
            active_preset: None,
            snapshots: Vec::new(),
            max_snapshots: max_snapshots.max(1),
        }
    }

    pub fn from_preset(preset: ProfilePreset, max_snapshots: usize) -> Self {
        Self {
            current: preset.build_profile(),
            active_preset: Some(preset),
            snapshots: Vec::new(),
            max_snapshots: max_snapshots.max(1),
        }
    }

    pub fn current(&self) -> &SettingsProfile {
        &self.current
    }

    pub fn current_mut(&mut self) -> &mut SettingsProfile {
        &mut self.current
    }

    pub fn active_preset(&self) -> Option<ProfilePreset> {
        self.active_preset
    }

    pub fn snapshot_depth(&self) -> usize {
        self.snapshots.len()
    }

    pub fn snapshots(&self) -> &[ProfileSnapshot] {
        &self.snapshots
    }

    /// Pushes the current profile onto the rollback stack, evicting the oldest snapshot
    /// if the stack is at capacity.
    pub fn push_snapshot(&mut self, label: impl Into<String>) {
        if self.snapshots.len() >= self.max_snapshots {
            self.snapshots.remove(0);
        }
        self.snapshots.push(ProfileSnapshot {
            label: label.into(),
            preset: self.active_preset,
            profile: self.current.clone(),
        });
    }

    /// Computes a non-mutating preview diff for switching to `preset`.
    pub fn preview_preset_diff(&self, preset: ProfilePreset) -> ProfileDiff {
        let target = preset.build_profile();
        ProfileDiff::compute(&self.current, &target)
    }

    /// Switches to `preset`, pushing the previous state onto the rollback stack and
    /// returning the semantic diff applied.
    pub fn switch_preset(&mut self, preset: ProfilePreset) -> ProfileDiff {
        let mut target = preset.build_profile();
        target.revision = self.current.revision.saturating_add(1);
        let diff = ProfileDiff::compute(&self.current, &target);
        self.push_snapshot(format!("before preset {}", preset.label()));
        self.current = target;
        self.active_preset = Some(preset);
        diff
    }

    /// Atomically parses `raw` and replaces `current`, pushing a rollback snapshot only
    /// if the incoming payload passes full validation and checksum verification.
    pub fn apply_atomic(
        &mut self,
        raw: &str,
        snapshot_label: impl Into<String>,
    ) -> Result<ProfileDiff, ProfileParseError> {
        let incoming = SettingsProfile::parse_atomic(raw)?;
        let diff = ProfileDiff::compute(&self.current, &incoming);
        self.push_snapshot(snapshot_label);
        self.current = incoming;
        self.active_preset = None;
        Ok(diff)
    }

    /// Rolls back to the most recent snapshot on the stack, returning the diff from the
    /// previous current profile back to the restored snapshot.
    pub fn rollback(&mut self) -> Option<ProfileDiff> {
        let snap = self.snapshots.pop()?;
        let diff = ProfileDiff::compute(&self.current, &snap.profile);
        self.current = snap.profile;
        self.active_preset = snap.preset;
        Some(diff)
    }

    /// Atomically rolls back `steps` snapshots if `1 <= steps <= snapshot_depth()`.
    pub fn rollback_steps(&mut self, steps: usize) -> Option<ProfileDiff> {
        if steps == 0 || steps > self.snapshots.len() {
            return None;
        }
        let target_idx = self.snapshots.len() - steps;
        let snap = self.snapshots.remove(target_idx);
        self.snapshots.truncate(target_idx);
        let diff = ProfileDiff::compute(&self.current, &snap.profile);
        self.current = snap.profile;
        self.active_preset = snap.preset;
        Some(diff)
    }
}

fn escape_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// 64-bit FNV-1a checksum over profile name, revision, and canonical body.
fn compute_checksum(name: &str, revision: u64, body: &str) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x100000001b3;
    let mut h = FNV_OFFSET;
    let feed = |hash: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *hash ^= b as u64;
            *hash = hash.wrapping_mul(FNV_PRIME);
        }
    };
    feed(&mut h, name.as_bytes());
    feed(&mut h, &[0xff]);
    feed(&mut h, &revision.to_le_bytes());
    feed(&mut h, &[0xfe]);
    feed(&mut h, body.as_bytes());
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_serialize_and_parse_round_trip() {
        let mut p = ProfilePreset::Workstation.build_profile();
        p.revision = 7;
        p.set(ProfileSection::Collar, "note", "graft\\prune\nnewline");

        let serialized = p.serialize_atomic();
        assert!(serialized.starts_with(PROFILE_MAGIC));
        assert!(serialized.contains("[display]"));
        assert!(serialized.contains("[audio]"));
        assert!(serialized.contains("[input]"));
        assert!(serialized.contains("[theme]"));
        assert!(serialized.contains("[power]"));
        assert!(serialized.contains("[collar]"));
        assert!(serialized.contains("[a11y]"));

        let parsed = SettingsProfile::parse_atomic(&serialized).expect("round-trip parse failed");
        assert_eq!(parsed, p);
        assert_eq!(
            parsed.get(ProfileSection::Collar, "note"),
            Some("graft\\prune\nnewline")
        );
    }

    #[test]
    fn atomic_parse_rejects_corrupted_or_truncated_payloads() {
        let p = ProfilePreset::Cinema.build_profile();
        let serialized = p.serialize_atomic();

        // Corrupt a single byte in the body -> checksum mismatch.
        let tampered = serialized.replacen("volume_pct = 90", "volume_pct = 91", 1);
        assert!(matches!(
            SettingsProfile::parse_atomic(&tampered),
            Err(ProfileParseError::ChecksumMismatch { .. })
        ));

        // Truncated payload -> checksum mismatch.
        let truncated = &serialized[..serialized.len() / 2];
        assert!(SettingsProfile::parse_atomic(truncated).is_err());

        // Missing magic header.
        assert_eq!(
            SettingsProfile::parse_atomic("[display]\nscale_pct = 100\n"),
            Err(ProfileParseError::MissingMagicHeader)
        );

        // Unknown section.
        let bad_sec = format!("{}\n[unknown_sec]\nfoo = bar\n", PROFILE_MAGIC);
        assert!(matches!(
            SettingsProfile::parse_atomic(&bad_sec),
            Err(ProfileParseError::UnknownSection { .. })
        ));
    }

    #[test]
    fn semantic_diff_computes_added_removed_changed_and_inverts() {
        let mut before = SettingsProfile::new("Before");
        before.set(ProfileSection::Display, "scale_pct", "100");
        before.set(ProfileSection::Audio, "volume_pct", "70");
        before.set(ProfileSection::Power, "legacy_flag", "true");

        let mut after = SettingsProfile::new("After");
        after.set(ProfileSection::Display, "scale_pct", "100"); // unchanged
        after.set(ProfileSection::Audio, "volume_pct", "85"); // changed
        after.set(ProfileSection::A11y, "high_contrast", "true"); // added

        let diff = ProfileDiff::compute(&before, &after);
        assert!(!diff.is_empty());
        assert_eq!(diff.added.len(), 1);
        assert_eq!(diff.removed.len(), 1);
        assert_eq!(diff.changed.len(), 1);
        assert_eq!(diff.total_changes(), 3);

        assert_eq!(diff.added[0].section, ProfileSection::A11y);
        assert_eq!(diff.added[0].key, "high_contrast");
        assert_eq!(diff.removed[0].section, ProfileSection::Power);
        assert_eq!(diff.removed[0].key, "legacy_flag");
        assert_eq!(diff.changed[0].old_value, "70");
        assert_eq!(diff.changed[0].new_value, "85");

        let applied = diff.apply(&before);
        assert_eq!(applied.sections, after.sections);

        let reverted = diff.invert().apply(&applied);
        assert_eq!(reverted.sections, before.sections);

        let summary = diff.format_summary();
        assert!(summary.contains("+ [a11y] high_contrast = true"));
        assert!(summary.contains("- [power] legacy_flag = true"));
        assert!(summary.contains("~ [audio] volume_pct: 70 -> 85"));
    }

    #[test]
    fn preset_switching_and_rollback_stack_restore_exact_state() {
        let mut mgr = ProfileManager::from_preset(ProfilePreset::Workstation, DEFAULT_MAX_SNAPSHOTS);
        assert_eq!(mgr.active_preset(), Some(ProfilePreset::Workstation));
        assert_eq!(mgr.snapshot_depth(), 0);
        let initial = mgr.current().clone();

        // Preview does not mutate.
        let preview = mgr.preview_preset_diff(ProfilePreset::BatterySaver);
        assert!(!preview.is_empty());
        assert_eq!(mgr.snapshot_depth(), 0);

        // Switch Workstation -> BatterySaver -> HighContrast -> Cinema.
        let d1 = mgr.switch_preset(ProfilePreset::BatterySaver);
        assert_eq!(d1, preview);
        assert_eq!(mgr.active_preset(), Some(ProfilePreset::BatterySaver));
        assert_eq!(mgr.current().get(ProfileSection::Power, "mode"), Some("battery-saver"));
        assert_eq!(mgr.snapshot_depth(), 1);

        let _d2 = mgr.switch_preset(ProfilePreset::HighContrast);
        assert_eq!(mgr.active_preset(), Some(ProfilePreset::HighContrast));
        assert_eq!(mgr.current().get(ProfileSection::A11y, "high_contrast"), Some("true"));
        assert_eq!(mgr.current().get(ProfileSection::A11y, "font_scale_pct"), Some("125"));
        assert_eq!(mgr.snapshot_depth(), 2);

        let _d3 = mgr.switch_preset(ProfilePreset::Cinema);
        assert_eq!(mgr.active_preset(), Some(ProfilePreset::Cinema));
        assert_eq!(mgr.snapshot_depth(), 3);

        // Rollback 1 step -> HighContrast.
        let rb1 = mgr.rollback().expect("rollback 1");
        assert!(!rb1.is_empty());
        assert_eq!(mgr.active_preset(), Some(ProfilePreset::HighContrast));
        assert_eq!(mgr.snapshot_depth(), 2);

        // Rollback 2 steps -> initial Workstation.
        let rb2 = mgr.rollback_steps(2).expect("rollback 2 steps");
        assert!(!rb2.is_empty());
        assert_eq!(mgr.active_preset(), Some(ProfilePreset::Workstation));
        assert_eq!(mgr.current(), &initial);
        assert_eq!(mgr.snapshot_depth(), 0);
        assert!(mgr.rollback().is_none());
    }

    #[test]
    fn apply_atomic_is_all_or_nothing_and_respects_snapshot_bound() {
        let mut mgr = ProfileManager::from_preset(ProfilePreset::Workstation, 2);
        let before = mgr.current().clone();

        // Invalid payload leaves manager completely untouched.
        assert!(mgr.apply_atomic("corrupt payload", "bad").is_err());
        assert_eq!(mgr.current(), &before);
        assert_eq!(mgr.snapshot_depth(), 0);

        // Valid atomic applies push snapshots up to max_snapshots = 2.
        let p1 = ProfilePreset::Cinema.build_profile().serialize_atomic();
        let p2 = ProfilePreset::BatterySaver.build_profile().serialize_atomic();
        let p3 = ProfilePreset::HighContrast.build_profile().serialize_atomic();

        assert!(mgr.apply_atomic(&p1, "snap1").is_ok());
        assert!(mgr.apply_atomic(&p2, "snap2").is_ok());
        assert!(mgr.apply_atomic(&p3, "snap3").is_ok());
        assert_eq!(mgr.snapshot_depth(), 2);
        assert_eq!(mgr.snapshots()[0].label, "snap2");
        assert_eq!(mgr.snapshots()[1].label, "snap3");
    }

    #[test]
    fn all_presets_cover_all_seven_sections_and_parse_by_name() {
        for preset in ProfilePreset::ALL {
            assert_eq!(ProfilePreset::parse(preset.as_str()), Some(preset));
            let profile = preset.build_profile();
            for sec in ProfileSection::ALL {
                assert!(
                    profile.sections.get(&sec).is_some_and(|m| !m.is_empty()),
                    "preset {:?} missing section {:?}",
                    preset,
                    sec
                );
            }
        }
    }
}
