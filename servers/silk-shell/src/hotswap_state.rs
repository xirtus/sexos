// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable Zero-Drop Live `hotswap` State Capsule
//! (`ShellHotswapCapsule`, `PreservedWorkspace`, `PreservedWindowEntry`, `PreservedLockState`,
//! `export_shell_state`, `hydrate_shell_state`) for Silk Shell.
//!
//! Captures and restores the full desktop session across a live Silk Shell `hotswap` with:
//! - Zero closed windows and exact MRU focus-stack preservation (`window_id`, `owner_pd`,
//!   `workspace_id`, `x/y/w/h`, `floating`, `fullscreen`, `minimized`).
//! - Zero lost workspace focus, workspace names, and monitor bindings.
//! - Active declarative window rules (`RuleEngine`), OOBE completion state, WCAG-AA accent
//!   tokens (`>= 450`, i.e. 4.50:1), and trusted X9 Continuity peers.
//! - **Fail-Closed Lock Screen Invariant:** if `session_locked == true` before `hotswap`,
//!   if the target shell is already locked, OR if the capsule fails SHA-256 integrity or
//!   binary decode verification, the hydrated shell MUST boot with `session_locked = true`.
//!
//! Uses pure integer arithmetic only (compatible with `x86_64-sex.json` `+soft-float`),
//! `#![forbid(unsafe_code)]`, and canonical SexOS UI terminology (`graft`, `prune`, `hotswap`,
//! `Reboot`).

#![forbid(unsafe_code)]
#![allow(dead_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::lock_screen::{ct_eq, LockPhase, NotificationPrivacy};
use super::oobe_wizard::{CollarTrustProfile, OobeStep, OobeWizard, WallpaperAccent};
use super::session_restore;
use super::shell_ui_actions::{AccentThemeTokens, ShellUiCommand, WCAG_AA_MIN_CONTRAST_X100};
use super::spaces_mgr::{self, SpacesManager};
use super::switcher::WindowSwitcher;
use super::window_rules::{MatchPattern, MatchSpec, RuleAction, WindowRule};
use super::x9_continuity::{ScreenEdge, X9ContinuityBridge, X9DeviceClass, X9Peer};
use super::{DesktopHub, DesktopWindow};

/// Magic 8-byte header identifying a Silk Shell `hotswap` state capsule (`SXHS0001`).
pub const CAPSULE_MAGIC: [u8; 8] = *b"SXHS0001";

/// Current binary capsule schema version.
pub const CAPSULE_SCHEMA_VERSION: u32 = 1;

/// Maximum number of workspaces accepted during capsule decode.
pub const MAX_CAPSULE_WORKSPACES: usize = 32;

/// Maximum number of windows accepted during capsule decode.
pub const MAX_CAPSULE_WINDOWS: usize = 512;

/// Maximum number of window rules accepted during capsule decode.
pub const MAX_CAPSULE_RULES: usize = 256;

/// Maximum number of trusted X9 Continuity peers accepted during capsule decode.
pub const MAX_CAPSULE_X9_PEERS: usize = 64;

/// Maximum byte length of any single string field in a capsule.
pub const MAX_CAPSULE_STRING_BYTES: usize = 1024;

/// Upper bound when scanning `RuleEngine` IDs during `export_shell_state`.
const MAX_RULE_SCAN_ID: u32 = 2048;

// ─────────────────────────────────────────────────────────────────────────────
// Pure-Rust `#![no_std]` SHA-256 (FIPS 180-4, pure integer arithmetic)
// ─────────────────────────────────────────────────────────────────────────────

const SHA256_H0: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
    0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
    0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
    0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
    0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
    0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
    0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
    0xc671_78f2,
];

fn sha256_compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        let base = i * 4;
        w[i] = u32::from_be_bytes([
            block[base],
            block[base + 1],
            block[base + 2],
            block[base + 3],
        ]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

/// Compute the FIPS 180-4 SHA-256 digest of `data` using pure integer arithmetic.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut state = SHA256_H0;
    let mut offset = 0usize;

    while offset + 64 <= data.len() {
        let mut block = [0u8; 64];
        block.copy_from_slice(&data[offset..offset + 64]);
        sha256_compress(&mut state, &block);
        offset += 64;
    }

    let rem = &data[offset..];
    let mut pad = [0u8; 64];
    pad[..rem.len()].copy_from_slice(rem);
    pad[rem.len()] = 0x80;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    if rem.len() >= 56 {
        sha256_compress(&mut state, &pad);
        pad = [0u8; 64];
    }
    pad[56..64].copy_from_slice(&bit_len.to_be_bytes());
    sha256_compress(&mut state, &pad);

    let mut digest = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

// ─────────────────────────────────────────────────────────────────────────────
// Capsule Data Structures
// ─────────────────────────────────────────────────────────────────────────────

/// Preserved workspace metadata across a Silk Shell live `hotswap`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedWorkspace {
    pub workspace_id: u8,
    pub name: String,
    pub monitor_id: u32,
    pub active: bool,
    pub window_count: u16,
}

/// Preserved window entry and focus-stack rank across a Silk Shell live `hotswap`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedWindowEntry {
    pub window_id: u64,
    pub owner_pd: u64,
    pub app_id: u32,
    pub app_name: String,
    pub title: String,
    pub workspace_id: u8,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub floating: bool,
    pub fullscreen: bool,
    pub minimized: bool,
    /// Zero-based MRU focus rank (`0` = topmost focused window).
    pub focus_rank: u32,
}

/// Preserved declarative window rule (`WindowRule`) snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedWindowRule {
    pub id: u32,
    pub name: String,
    pub priority: i32,
    pub enabled: bool,
    pub stop_on_match: bool,
    pub matcher: MatchSpec,
    pub actions: Vec<RuleAction>,
}

impl From<&WindowRule> for PreservedWindowRule {
    fn from(r: &WindowRule) -> Self {
        Self {
            id: r.id,
            name: r.name.clone(),
            priority: r.priority,
            enabled: r.enabled,
            stop_on_match: r.stop_on_match,
            matcher: r.matcher.clone(),
            actions: r.actions.clone(),
        }
    }
}

impl PreservedWindowRule {
    fn to_window_rule(&self) -> WindowRule {
        WindowRule {
            id: self.id,
            name: self.name.clone(),
            priority: self.priority,
            enabled: self.enabled,
            matcher: self.matcher.clone(),
            actions: self.actions.clone(),
            stop_on_match: self.stop_on_match,
        }
    }
}

/// Preserved lock-screen posture enforcing the Fail-Closed Lock Screen Invariant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreservedLockState {
    /// `true` when the session was locked prior to `hotswap`.
    pub session_locked: bool,
    /// Timestamp when lock engaged, if locked.
    pub locked_at_ms: Option<u64>,
    pub idle_timeout_ms: u64,
    pub grace_ms: u64,
    pub allow_media_controls: bool,
    pub notification_privacy: NotificationPrivacy,
}

impl PreservedLockState {
    /// Fail-closed default lock posture used when capsule verification fails.
    pub const fn fail_closed(now_ms: u64) -> Self {
        Self {
            session_locked: true,
            locked_at_ms: Some(now_ms),
            idle_timeout_ms: super::lock_screen::DEFAULT_IDLE_TIMEOUT_MS,
            grace_ms: super::lock_screen::DEFAULT_GRACE_MS,
            allow_media_controls: false,
            notification_privacy: NotificationPrivacy::HideBody,
        }
    }
}

/// Preserved First-Boot Onboarding (`OobeWizard`) completion and configuration state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedOobeState {
    pub completed: bool,
    pub current_step_index: u8,
    pub display_scale_percent: u16,
    pub language: String,
    pub keymap: String,
    pub collar_profile: CollarTrustProfile,
    pub wallpaper_accent: WallpaperAccent,
}

/// Preserved trusted X9 Continuity peer record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedX9Peer {
    pub id: u64,
    pub name: String,
    pub device_class: X9DeviceClass,
    pub screen_edge: Option<ScreenEdge>,
    pub trusted: bool,
    pub paired_at_ms: u64,
    pub last_seen_ms: u64,
}

impl From<&X9Peer> for PreservedX9Peer {
    fn from(p: &X9Peer) -> Self {
        Self {
            id: p.id,
            name: p.name.clone(),
            device_class: p.device_class,
            screen_edge: p.screen_edge,
            trusted: p.trusted,
            paired_at_ms: p.paired_at_ms,
            last_seen_ms: p.last_seen_ms,
        }
    }
}

/// Errors returned when decoding, verifying, or hydrating a `ShellHotswapCapsule`.
///
/// Every error triggers the Fail-Closed Lock Screen Invariant on the target `DesktopHub`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotswapCapsuleError {
    /// Input buffer is shorter than the required header/digest or truncated mid-record.
    Truncated,
    /// Leading 8-byte magic did not match `SXHS0001`.
    InvalidMagic,
    /// Capsule schema version is not supported by this Silk Shell build.
    UnsupportedSchemaVersion(u32),
    /// A collection or string length exceeded safety bounds.
    BoundsExceeded,
    /// An encoded enum discriminant or boolean byte was invalid.
    InvalidEncoding,
    /// Unexpected trailing bytes remained after decoding the capsule.
    TrailingBytes,
    /// SHA-256 digest mismatch — capsule was tampered with or corrupted.
    DigestMismatch,
}

impl HotswapCapsuleError {
    /// Canonical user-facing status message for the Silk Shell lock banner.
    pub const fn status_message(self) -> &'static str {
        match self {
            Self::Truncated => "hotswap state capsule truncated; session locked fail-closed",
            Self::InvalidMagic => "hotswap state capsule header invalid; session locked fail-closed",
            Self::UnsupportedSchemaVersion(_) => {
                "hotswap state capsule schema unsupported; session locked fail-closed"
            }
            Self::BoundsExceeded => {
                "hotswap state capsule bounds exceeded; session locked fail-closed"
            }
            Self::InvalidEncoding => {
                "hotswap state capsule encoding invalid; session locked fail-closed"
            }
            Self::TrailingBytes => {
                "hotswap state capsule trailing bytes detected; session locked fail-closed"
            }
            Self::DigestMismatch => {
                "hotswap state capsule SHA-256 verification failed; session locked fail-closed"
            }
        }
    }
}

/// Summary returned after successfully hydrating a verified `ShellHotswapCapsule`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HydrationReport {
    pub workspaces_restored: usize,
    pub active_workspace_id: u8,
    pub windows_restored: usize,
    pub focused_window_id: Option<u64>,
    pub window_rules_restored: usize,
    pub trusted_x9_peers_restored: usize,
    pub oobe_completed: bool,
    pub accent_wcag_aa_verified: bool,
    pub session_locked: bool,
    pub status_banner: String,
}

impl HydrationReport {
    /// Collect user-facing strings emitted by this report for canonical terminology audits.
    pub fn collect_ui_strings(&self) -> Vec<String> {
        vec![self.status_banner.clone()]
    }
}

/// Integrity-protected Silk Shell live `hotswap` state capsule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellHotswapCapsule {
    pub schema_version: u32,
    pub captured_at_ms: u64,
    pub screen_width: u32,
    pub screen_height: u32,
    pub active_workspace_id: u8,
    pub workspaces: Vec<PreservedWorkspace>,
    pub windows: Vec<PreservedWindowEntry>,
    pub window_rules: Vec<PreservedWindowRule>,
    pub lock_state: PreservedLockState,
    pub oobe_state: PreservedOobeState,
    pub accent_tokens: AccentThemeTokens,
    pub trusted_x9_peers: Vec<PreservedX9Peer>,
    pub sha256_digest: [u8; 32],
}

impl ShellHotswapCapsule {
    /// Recompute and store `self.sha256_digest` over the canonical encoded capsule body.
    pub fn seal(&mut self) {
        let body = self.encode_canonical_body();
        self.sha256_digest = sha256(&body);
    }

    /// Verify schema version and constant-time SHA-256 digest over the canonical body.
    pub fn verify_integrity(&self) -> Result<(), HotswapCapsuleError> {
        if self.schema_version != CAPSULE_SCHEMA_VERSION {
            return Err(HotswapCapsuleError::UnsupportedSchemaVersion(
                self.schema_version,
            ));
        }
        let expected = sha256(&self.encode_canonical_body());
        if !ct_eq(&expected, &self.sha256_digest) {
            return Err(HotswapCapsuleError::DigestMismatch);
        }
        Ok(())
    }

    /// Serialize the capsule into a self-contained binary payload:
    /// `CAPSULE_MAGIC (8) || canonical_body || sha256_digest (32)`.
    pub fn to_bytes(&self) -> Vec<u8> {
        let body = self.encode_canonical_body();
        let mut out = Vec::with_capacity(CAPSULE_MAGIC.len() + body.len() + 32);
        out.extend_from_slice(&CAPSULE_MAGIC);
        out.extend_from_slice(&body);
        out.extend_from_slice(&self.sha256_digest);
        out
    }

    /// Decode and cryptographically verify a binary `ShellHotswapCapsule`.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, HotswapCapsuleError> {
        if bytes.len() < CAPSULE_MAGIC.len() + 32 {
            return Err(HotswapCapsuleError::Truncated);
        }
        if bytes[..8] != CAPSULE_MAGIC {
            return Err(HotswapCapsuleError::InvalidMagic);
        }
        let body_bytes = &bytes[8..bytes.len() - 32];
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&bytes[bytes.len() - 32..]);

        // Verify SHA-256 over raw body bytes first in constant time before parsing.
        let computed = sha256(body_bytes);
        if !ct_eq(&computed, &digest) {
            return Err(HotswapCapsuleError::DigestMismatch);
        }

        let mut dec = Decoder::new(body_bytes);
        let schema_version = dec.read_u32()?;
        if schema_version != CAPSULE_SCHEMA_VERSION {
            return Err(HotswapCapsuleError::UnsupportedSchemaVersion(schema_version));
        }
        let captured_at_ms = dec.read_u64()?;
        let screen_width = dec.read_u32()?;
        let screen_height = dec.read_u32()?;
        let active_workspace_id = dec.read_u8()?;

        // Workspaces
        let ws_len = dec.read_u32()? as usize;
        if ws_len > MAX_CAPSULE_WORKSPACES {
            return Err(HotswapCapsuleError::BoundsExceeded);
        }
        let mut workspaces = Vec::with_capacity(ws_len);
        for _ in 0..ws_len {
            workspaces.push(PreservedWorkspace {
                workspace_id: dec.read_u8()?,
                name: dec.read_string()?,
                monitor_id: dec.read_u32()?,
                active: dec.read_bool()?,
                window_count: dec.read_u16()?,
            });
        }

        // Windows (focus stack)
        let win_len = dec.read_u32()? as usize;
        if win_len > MAX_CAPSULE_WINDOWS {
            return Err(HotswapCapsuleError::BoundsExceeded);
        }
        let mut windows = Vec::with_capacity(win_len);
        for _ in 0..win_len {
            windows.push(PreservedWindowEntry {
                window_id: dec.read_u64()?,
                owner_pd: dec.read_u64()?,
                app_id: dec.read_u32()?,
                app_name: dec.read_string()?,
                title: dec.read_string()?,
                workspace_id: dec.read_u8()?,
                x: dec.read_i32()?,
                y: dec.read_i32()?,
                w: dec.read_u32()?,
                h: dec.read_u32()?,
                floating: dec.read_bool()?,
                fullscreen: dec.read_bool()?,
                minimized: dec.read_bool()?,
                focus_rank: dec.read_u32()?,
            });
        }

        // Window rules
        let rules_len = dec.read_u32()? as usize;
        if rules_len > MAX_CAPSULE_RULES {
            return Err(HotswapCapsuleError::BoundsExceeded);
        }
        let mut window_rules = Vec::with_capacity(rules_len);
        for _ in 0..rules_len {
            let id = dec.read_u32()?;
            let name = dec.read_string()?;
            let priority = dec.read_i32()?;
            let enabled = dec.read_bool()?;
            let stop_on_match = dec.read_bool()?;
            let app_id_pat = dec.read_opt_match_pattern()?;
            let title_pat = dec.read_opt_match_pattern()?;
            let negate_app_id = dec.read_bool()?;
            let negate_title = dec.read_bool()?;
            let matcher = MatchSpec {
                app_id: app_id_pat,
                title: title_pat,
                negate_app_id,
                negate_title,
            };
            let actions_len = dec.read_u32()? as usize;
            if actions_len > 64 {
                return Err(HotswapCapsuleError::BoundsExceeded);
            }
            let mut actions = Vec::with_capacity(actions_len);
            for _ in 0..actions_len {
                actions.push(dec.read_rule_action()?);
            }
            window_rules.push(PreservedWindowRule {
                id,
                name,
                priority,
                enabled,
                stop_on_match,
                matcher,
                actions,
            });
        }

        // Lock state
        let session_locked = dec.read_bool()?;
        let has_locked_at = dec.read_bool()?;
        let locked_at_val = dec.read_u64()?;
        let locked_at_ms = if has_locked_at {
            Some(locked_at_val)
        } else {
            None
        };
        let idle_timeout_ms = dec.read_u64()?;
        let grace_ms = dec.read_u64()?;
        let allow_media_controls = dec.read_bool()?;
        let notification_privacy = match dec.read_u8()? {
            0 => NotificationPrivacy::ShowFull,
            1 => NotificationPrivacy::HideBody,
            2 => NotificationPrivacy::HideAll,
            _ => return Err(HotswapCapsuleError::InvalidEncoding),
        };
        let lock_state = PreservedLockState {
            session_locked,
            locked_at_ms,
            idle_timeout_ms,
            grace_ms,
            allow_media_controls,
            notification_privacy,
        };

        // OOBE state
        let oobe_completed = dec.read_bool()?;
        let current_step_index = dec.read_u8()?;
        let display_scale_percent = dec.read_u16()?;
        let language = dec.read_string()?;
        let keymap = dec.read_string()?;
        let collar_profile = match dec.read_u8()? {
            0 => CollarTrustProfile::Strict,
            1 => CollarTrustProfile::Balanced,
            2 => CollarTrustProfile::Developer,
            _ => return Err(HotswapCapsuleError::InvalidEncoding),
        };
        let wallpaper_accent = match dec.read_u8()? {
            0 => WallpaperAccent::Noir,
            1 => WallpaperAccent::Alabaster,
            2 => WallpaperAccent::Nord,
            3 => WallpaperAccent::TokyoNight,
            4 => WallpaperAccent::RosePine,
            5 => WallpaperAccent::SilkCrimson,
            _ => return Err(HotswapCapsuleError::InvalidEncoding),
        };
        let oobe_state = PreservedOobeState {
            completed: oobe_completed,
            current_step_index,
            display_scale_percent,
            language,
            keymap,
            collar_profile,
            wallpaper_accent,
        };

        // WCAG-AA Accent tokens
        let accent_tokens = AccentThemeTokens {
            primary_rgb: dec.read_u32()? & 0x00FF_FFFF,
            surface_rgb: dec.read_u32()? & 0x00FF_FFFF,
            on_accent_rgb: dec.read_u32()? & 0x00FF_FFFF,
            contrast_x100: dec.read_u16()?,
        };

        // Trusted X9 peers
        let peers_len = dec.read_u32()? as usize;
        if peers_len > MAX_CAPSULE_X9_PEERS {
            return Err(HotswapCapsuleError::BoundsExceeded);
        }
        let mut trusted_x9_peers = Vec::with_capacity(peers_len);
        for _ in 0..peers_len {
            let id = dec.read_u64()?;
            let name = dec.read_string()?;
            let device_class = match dec.read_u8()? {
                0 => X9DeviceClass::Desktop,
                1 => X9DeviceClass::Laptop,
                2 => X9DeviceClass::Tablet,
                3 => X9DeviceClass::Phone,
                _ => return Err(HotswapCapsuleError::InvalidEncoding),
            };
            let screen_edge = match dec.read_u8()? {
                0 => None,
                1 => Some(ScreenEdge::Left),
                2 => Some(ScreenEdge::Right),
                3 => Some(ScreenEdge::Top),
                4 => Some(ScreenEdge::Bottom),
                _ => return Err(HotswapCapsuleError::InvalidEncoding),
            };
            let trusted = dec.read_bool()?;
            let paired_at_ms = dec.read_u64()?;
            let last_seen_ms = dec.read_u64()?;
            trusted_x9_peers.push(PreservedX9Peer {
                id,
                name,
                device_class,
                screen_edge,
                trusted,
                paired_at_ms,
                last_seen_ms,
            });
        }

        if !dec.is_empty() {
            return Err(HotswapCapsuleError::TrailingBytes);
        }

        let capsule = Self {
            schema_version,
            captured_at_ms,
            screen_width,
            screen_height,
            active_workspace_id,
            workspaces,
            windows,
            window_rules,
            lock_state,
            oobe_state,
            accent_tokens,
            trusted_x9_peers,
            sha256_digest: digest,
        };
        capsule.verify_integrity()?;
        Ok(capsule)
    }

    /// Deterministically encode all capsule fields (excluding `sha256_digest`) in little-endian.
    pub fn encode_canonical_body(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_u32(&mut out, self.schema_version);
        write_u64(&mut out, self.captured_at_ms);
        write_u32(&mut out, self.screen_width);
        write_u32(&mut out, self.screen_height);
        out.push(self.active_workspace_id);

        // Workspaces
        write_u32(&mut out, self.workspaces.len() as u32);
        for ws in &self.workspaces {
            out.push(ws.workspace_id);
            write_string(&mut out, &ws.name);
            write_u32(&mut out, ws.monitor_id);
            out.push(u8::from(ws.active));
            write_u16(&mut out, ws.window_count);
        }

        // Windows
        write_u32(&mut out, self.windows.len() as u32);
        for win in &self.windows {
            write_u64(&mut out, win.window_id);
            write_u64(&mut out, win.owner_pd);
            write_u32(&mut out, win.app_id);
            write_string(&mut out, &win.app_name);
            write_string(&mut out, &win.title);
            out.push(win.workspace_id);
            write_i32(&mut out, win.x);
            write_i32(&mut out, win.y);
            write_u32(&mut out, win.w);
            write_u32(&mut out, win.h);
            out.push(u8::from(win.floating));
            out.push(u8::from(win.fullscreen));
            out.push(u8::from(win.minimized));
            write_u32(&mut out, win.focus_rank);
        }

        // Window rules
        write_u32(&mut out, self.window_rules.len() as u32);
        for rule in &self.window_rules {
            write_u32(&mut out, rule.id);
            write_string(&mut out, &rule.name);
            write_i32(&mut out, rule.priority);
            out.push(u8::from(rule.enabled));
            out.push(u8::from(rule.stop_on_match));
            write_opt_match_pattern(&mut out, &rule.matcher.app_id);
            write_opt_match_pattern(&mut out, &rule.matcher.title);
            out.push(u8::from(rule.matcher.negate_app_id));
            out.push(u8::from(rule.matcher.negate_title));
            write_u32(&mut out, rule.actions.len() as u32);
            for act in &rule.actions {
                write_rule_action(&mut out, *act);
            }
        }

        // Lock state
        out.push(u8::from(self.lock_state.session_locked));
        out.push(u8::from(self.lock_state.locked_at_ms.is_some()));
        write_u64(&mut out, self.lock_state.locked_at_ms.unwrap_or(0));
        write_u64(&mut out, self.lock_state.idle_timeout_ms);
        write_u64(&mut out, self.lock_state.grace_ms);
        out.push(u8::from(self.lock_state.allow_media_controls));
        out.push(match self.lock_state.notification_privacy {
            NotificationPrivacy::ShowFull => 0,
            NotificationPrivacy::HideBody => 1,
            NotificationPrivacy::HideAll => 2,
        });

        // OOBE state
        out.push(u8::from(self.oobe_state.completed));
        out.push(self.oobe_state.current_step_index);
        write_u16(&mut out, self.oobe_state.display_scale_percent);
        write_string(&mut out, &self.oobe_state.language);
        write_string(&mut out, &self.oobe_state.keymap);
        out.push(match self.oobe_state.collar_profile {
            CollarTrustProfile::Strict => 0,
            CollarTrustProfile::Balanced => 1,
            CollarTrustProfile::Developer => 2,
        });
        out.push(match self.oobe_state.wallpaper_accent {
            WallpaperAccent::Noir => 0,
            WallpaperAccent::Alabaster => 1,
            WallpaperAccent::Nord => 2,
            WallpaperAccent::TokyoNight => 3,
            WallpaperAccent::RosePine => 4,
            WallpaperAccent::SilkCrimson => 5,
        });

        // Accent tokens
        write_u32(&mut out, self.accent_tokens.primary_rgb & 0x00FF_FFFF);
        write_u32(&mut out, self.accent_tokens.surface_rgb & 0x00FF_FFFF);
        write_u32(&mut out, self.accent_tokens.on_accent_rgb & 0x00FF_FFFF);
        write_u16(&mut out, self.accent_tokens.contrast_x100);

        // Trusted X9 peers
        write_u32(&mut out, self.trusted_x9_peers.len() as u32);
        for peer in &self.trusted_x9_peers {
            write_u64(&mut out, peer.id);
            write_string(&mut out, &peer.name);
            out.push(match peer.device_class {
                X9DeviceClass::Desktop => 0,
                X9DeviceClass::Laptop => 1,
                X9DeviceClass::Tablet => 2,
                X9DeviceClass::Phone => 3,
            });
            out.push(match peer.screen_edge {
                None => 0,
                Some(ScreenEdge::Left) => 1,
                Some(ScreenEdge::Right) => 2,
                Some(ScreenEdge::Top) => 3,
                Some(ScreenEdge::Bottom) => 4,
            });
            out.push(u8::from(peer.trusted));
            write_u64(&mut out, peer.paired_at_ms);
            write_u64(&mut out, peer.last_seen_ms);
        }

        out
    }

    /// Collect canonical user-facing status/label strings for UI terminology audits.
    pub fn collect_ui_strings(&self) -> Vec<String> {
        let mut out = Vec::new();
        out.push(format!(
            "Silk Shell live hotswap capsule: {} workspaces, {} windows",
            self.workspaces.len(),
            self.windows.len()
        ));
        out.push(String::from(self.oobe_state.collar_profile.label()));
        out.push(String::from(self.oobe_state.collar_profile.description()));
        out.push(String::from(self.oobe_state.wallpaper_accent.label()));
        out.push(String::from(
            HotswapCapsuleError::DigestMismatch.status_message(),
        ));
        out.push(String::from(
            HotswapCapsuleError::Truncated.status_message(),
        ));
        out
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Export & Hydrate API
// ─────────────────────────────────────────────────────────────────────────────

/// Capture a SHA-256-sealed `ShellHotswapCapsule` from a live `DesktopHub`.
///
/// Preserves:
/// - Active workspaces, names, window counts, and monitor bindings.
/// - Complete window focus stack in MRU order (`focus_rank = 0` is focused).
/// - Active declarative window rules (`RuleEngine`).
/// - Lock screen state (`session_locked`, lock timestamp, idle/grace/privacy settings).
/// - OOBE completion state and configuration.
/// - WCAG-AA wallpaper accent theme tokens.
/// - Trusted X9 Continuity peers (untrusted peers are excluded).
pub fn export_shell_state(hub: &DesktopHub, captured_at_ms: u64) -> ShellHotswapCapsule {
    let screen = hub.screen_rect();
    let active_workspace_id = hub.spaces.active_index().min(u8::MAX as usize) as u8;

    // 1. Capture workspaces
    let mut workspaces = Vec::with_capacity(hub.spaces.len());
    for idx in 0..hub.spaces.len() {
        if let Some(slot) = hub.spaces.get(idx) {
            let ws_id = idx as u8;
            let monitor_id = hub
                .monitor_workspaces
                .workspace(ws_id)
                .map(|b| b.current_monitor)
                .unwrap_or(0);
            workspaces.push(PreservedWorkspace {
                workspace_id: ws_id,
                name: String::from(slot.name()),
                monitor_id,
                active: ws_id == active_workspace_id,
                window_count: slot.window_count,
            });
        }
    }

    // 2. Capture window focus stack in exact MRU order
    let mut mru_buf = vec![0u64; hub.windows().len().max(1)];
    let mru_count = hub.switcher.mru_ids(&mut mru_buf);
    let mru_slice = &mru_buf[..mru_count];

    let mut ordered_windows: Vec<&DesktopWindow> = Vec::with_capacity(hub.windows().len());
    for &wid in mru_slice {
        if let Some(win) = hub.windows().iter().find(|w| w.id == wid) {
            ordered_windows.push(win);
        }
    }
    // Append any registered window not yet in MRU list so zero windows are dropped.
    for win in hub.windows() {
        if !ordered_windows.iter().any(|w| w.id == win.id) {
            ordered_windows.push(win);
        }
    }

    let mut windows = Vec::with_capacity(ordered_windows.len());
    for (rank, win) in ordered_windows.iter().enumerate() {
        let (x, y, w, h, floating, fullscreen) = match win.floating_rect {
            Some(r) => (r.x, r.y, r.w, r.h, true, false),
            None => {
                let is_fs = win.width >= screen.w && win.height >= screen.h;
                (screen.x, screen.y, win.width, win.height, false, is_fs)
            }
        };
        windows.push(PreservedWindowEntry {
            window_id: win.id,
            owner_pd: u64::from(win.app_id),
            app_id: win.app_id,
            app_name: win.app_name.clone(),
            title: win.title.clone(),
            workspace_id: win.space,
            x,
            y,
            w,
            h,
            floating,
            fullscreen,
            minimized: win.minimized,
            focus_rank: rank as u32,
        });
    }

    // 3. Capture active declarative window rules
    let mut window_rules = Vec::with_capacity(hub.window_rules.len());
    if !hub.window_rules.is_empty() {
        for id in 1..=MAX_RULE_SCAN_ID {
            if let Some(rule) = hub.window_rules.get_rule(id) {
                window_rules.push(PreservedWindowRule::from(rule));
                if window_rules.len() >= hub.window_rules.len() {
                    break;
                }
            }
        }
    }

    // 4. Capture lock state (fail-closed)
    let locked_at_ms = match hub.lock.phase() {
        LockPhase::Locked { locked_at_ms } => Some(locked_at_ms),
        LockPhase::Unlocked | LockPhase::GracePeriod { .. } => None,
    };
    let lock_state = PreservedLockState {
        session_locked: hub.lock.is_locked(),
        locked_at_ms,
        idle_timeout_ms: hub.lock.idle_timeout_ms(),
        grace_ms: hub.lock.grace_ms(),
        allow_media_controls: hub.lock.allow_media_controls(),
        notification_privacy: hub.lock.notification_privacy(),
    };

    // 5. Capture OOBE state
    let oobe_cfg = hub.oobe.config();
    let oobe_state = PreservedOobeState {
        completed: hub.oobe.is_finished(),
        current_step_index: hub.oobe.current_step().index() as u8,
        display_scale_percent: oobe_cfg.display_scale_percent,
        language: oobe_cfg.language.clone(),
        keymap: oobe_cfg.keymap.clone(),
        collar_profile: oobe_cfg.collar_profile,
        wallpaper_accent: oobe_cfg.wallpaper_accent,
    };

    // 6. Capture WCAG-AA accent theme tokens
    let accent_tokens = hub.accent_theme_tokens();

    // 7. Capture trusted X9 Continuity peers
    let trusted_x9_peers: Vec<PreservedX9Peer> = hub
        .continuity
        .peers()
        .iter()
        .filter(|p| p.trusted)
        .map(PreservedX9Peer::from)
        .collect();

    let mut capsule = ShellHotswapCapsule {
        schema_version: CAPSULE_SCHEMA_VERSION,
        captured_at_ms,
        screen_width: screen.w,
        screen_height: screen.h,
        active_workspace_id,
        workspaces,
        windows,
        window_rules,
        lock_state,
        oobe_state,
        accent_tokens,
        trusted_x9_peers,
        sha256_digest: [0u8; 32],
    };
    capsule.seal();
    capsule
}

/// Engage the fail-closed lock screen on `hub` and dismiss all transient overlays.
fn enforce_fail_closed_lock(hub: &mut DesktopHub, now_ms: u64) {
    hub.dismiss_transient_overlays();
    hub.lock.lock_now(now_ms);
}

/// Hydrate a live `DesktopHub` from a `ShellHotswapCapsule` across a Silk Shell `hotswap`.
///
/// **Fail-Closed Lock Screen Invariant:**
/// - If `capsule.verify_integrity()` fails (tampered fields or bad SHA-256), `hub` is
///   immediately locked (`hub.is_locked() == true`) and `Err(e)` is returned.
/// - If `capsule.lock_state.session_locked == true` OR `hub` was already locked prior to
///   hydration, the hydrated `hub` ends with `hub.is_locked() == true` and all transient
///   overlays dismissed, while still preserving all workspaces, windows, rules, theme
///   tokens, and trusted X9 peers underneath the lock screen.
pub fn hydrate_shell_state(
    hub: &mut DesktopHub,
    capsule: &ShellHotswapCapsule,
    now_ms: u64,
) -> Result<HydrationReport, HotswapCapsuleError> {
    let was_locked_before = hub.is_locked();

    // Verify integrity BEFORE mutating any desktop state. On failure -> fail-closed lock!
    if let Err(err) = capsule.verify_integrity() {
        enforce_fail_closed_lock(hub, now_ms);
        return Err(err);
    }

    hub.dismiss_transient_overlays();

    // 1. Restore screen size if valid
    if capsule.screen_width > 0 && capsule.screen_height > 0 {
        hub.set_screen_size(capsule.screen_width, capsule.screen_height);
    }

    // 2. Restore workspaces & active workspace focus
    let mut new_spaces = SpacesManager::new();
    let target_ws_count = capsule
        .workspaces
        .len()
        .clamp(1, spaces_mgr::MAX_SPACES);
    while new_spaces.len() > target_ws_count {
        let last = new_spaces.len() - 1;
        let _ = new_spaces.close_empty(last);
    }
    while new_spaces.len() < target_ws_count {
        let _ = new_spaces.create(None);
    }
    for (idx, ws) in capsule.workspaces.iter().take(target_ws_count).enumerate() {
        let _ = new_spaces.rename(idx, &ws.name);
        let _ = hub
            .monitor_workspaces
            .bind_workspace(idx as u8, &ws.name, ws.monitor_id);
    }
    let active_ws = (capsule.active_workspace_id as usize)
        .min(new_spaces.len().saturating_sub(1));
    let _ = new_spaces.switch_to(active_ws);
    hub.spaces = new_spaces;

    // 3. Restore windows and exact MRU focus stack (zero closed windows)
    let existing_ids: Vec<u64> = hub.windows().iter().map(|w| w.id).collect();
    for id in existing_ids {
        hub.close_window(id);
    }
    hub.switcher = WindowSwitcher::new();

    // Sort by focus_rank descending and register with focus=true so focus_rank 0 ends up at MRU head!
    let mut sorted_windows: Vec<&PreservedWindowEntry> = capsule.windows.iter().collect();
    sorted_windows.sort_by(|a, b| b.focus_rank.cmp(&a.focus_rank));

    let max_space = hub.spaces.len().saturating_sub(1) as u8;
    for entry in &sorted_windows {
        let space = entry.workspace_id.min(max_space);
        let mut win = if entry.floating {
            DesktopWindow::floating(
                entry.window_id,
                entry.app_id,
                &entry.app_name,
                &entry.title,
                space,
                session_restore::Rect::new(entry.x, entry.y, entry.w.max(1), entry.h.max(1)),
            )
        } else {
            let (w, h) = if entry.fullscreen {
                let scr = hub.screen_rect();
                (scr.w, scr.h)
            } else {
                (entry.w.max(1), entry.h.max(1))
            };
            DesktopWindow::tiled(
                entry.window_id,
                entry.app_id,
                &entry.app_name,
                &entry.title,
                space,
                w,
                h,
            )
        };
        win.minimized = entry.minimized;
        hub.register_window(win, true);
    }
    hub.sync_space_window_counts();

    // 4. Restore active declarative window rules
    hub.window_rules.clear();
    let mut restored_rules = 0usize;
    for rule in &capsule.window_rules {
        hub.window_rules.add_rule(rule.to_window_rule());
        restored_rules += 1;
    }

    // 5. Restore OOBE completion & configuration state
    let mut restored_oobe = OobeWizard::new();
    restored_oobe.set_language_keymap(&capsule.oobe_state.language, &capsule.oobe_state.keymap);
    let _ = restored_oobe.set_display_theme(
        capsule.oobe_state.display_scale_percent,
        capsule.oobe_state.wallpaper_accent,
    );
    restored_oobe.set_collar_profile(capsule.oobe_state.collar_profile);
    if capsule.oobe_state.completed {
        while restored_oobe.current_step() != OobeStep::Ready {
            if restored_oobe.next_step().is_err() {
                break;
            }
        }
        let _ = restored_oobe.finish();
    } else {
        let target_idx = (capsule.oobe_state.current_step_index as usize)
            .min(OobeStep::Ready.index());
        while restored_oobe.current_step().index() < target_idx {
            if restored_oobe.next_step().is_err() {
                break;
            }
        }
    }
    hub.oobe = restored_oobe;

    // 6. Restore WCAG-AA accent tokens (validated >= 450, else safe default)
    let safe_accent = if capsule.accent_tokens.is_wcag_aa_compliant() {
        capsule.accent_tokens
    } else {
        AccentThemeTokens::default()
    };
    let accent_wcag_aa_verified = safe_accent.contrast_x100 >= WCAG_AA_MIN_CONTRAST_X100;
    // Temporarily ensure dispatch succeeds for theme sync if hub wasn't locked yet;
    // fail-closed lock is enforced immediately below.
    if !hub.is_locked() {
        let _ = hub.dispatch_ui_command(
            ShellUiCommand::ApplyWcagAccent {
                primary_rgb: safe_accent.primary_rgb,
                surface_rgb: safe_accent.surface_rgb,
                on_accent_rgb: safe_accent.on_accent_rgb,
                contrast_x100: safe_accent.contrast_x100,
            },
            now_ms,
        );
    }

    // 7. Restore trusted X9 Continuity peers
    let mut restored_continuity = X9ContinuityBridge::new();
    let mut restored_peers = 0usize;
    for peer in &capsule.trusted_x9_peers {
        if peer.trusted {
            let mut x9p = X9Peer::new(
                peer.id,
                &peer.name,
                peer.device_class,
                peer.screen_edge,
                true,
                peer.paired_at_ms,
            );
            x9p.last_seen_ms = peer.last_seen_ms;
            if restored_continuity.register_peer(x9p).is_ok() {
                restored_peers += 1;
            }
        }
    }
    hub.continuity = restored_continuity;

    // 8. Restore lock settings and enforce Fail-Closed Lock Screen Invariant
    hub.lock.set_idle_timeout_ms(capsule.lock_state.idle_timeout_ms);
    hub.lock.set_grace_ms(capsule.lock_state.grace_ms);
    hub.lock
        .set_allow_media_controls(capsule.lock_state.allow_media_controls);
    hub.lock
        .set_notification_privacy(capsule.lock_state.notification_privacy);

    let must_lock = was_locked_before || capsule.lock_state.session_locked;
    if must_lock {
        let lock_ts = capsule.lock_state.locked_at_ms.unwrap_or(now_ms);
        enforce_fail_closed_lock(hub, lock_ts);
    }

    let focused_window_id = hub.switcher.focused();
    let status_banner = if hub.is_locked() {
        format!(
            "Silk Shell hotswap complete ({} windows preserved; session locked)",
            hub.windows().len()
        )
    } else {
        format!(
            "Silk Shell hotswap complete ({} workspaces, {} windows restored)",
            hub.spaces.len(),
            hub.windows().len()
        )
    };

    Ok(HydrationReport {
        workspaces_restored: hub.spaces.len(),
        active_workspace_id: hub.spaces.active_index() as u8,
        windows_restored: hub.windows().len(),
        focused_window_id,
        window_rules_restored: restored_rules,
        trusted_x9_peers_restored: restored_peers,
        oobe_completed: hub.oobe.is_finished(),
        accent_wcag_aa_verified,
        session_locked: hub.is_locked(),
        status_banner,
    })
}

/// Decode and hydrate a `DesktopHub` from raw serialized capsule bytes.
///
/// **Fail-Closed Lock Screen Invariant:** any decode error, truncation, corrupt header,
/// or SHA-256 mismatch immediately locks `hub` (`hub.is_locked() == true`) before returning `Err`.
pub fn hydrate_shell_state_bytes(
    hub: &mut DesktopHub,
    bytes: &[u8],
    now_ms: u64,
) -> Result<HydrationReport, HotswapCapsuleError> {
    let capsule = match ShellHotswapCapsule::from_bytes(bytes) {
        Ok(c) => c,
        Err(err) => {
            enforce_fail_closed_lock(hub, now_ms);
            return Err(err);
        }
    };
    hydrate_shell_state(hub, &capsule, now_ms)
}

// ─────────────────────────────────────────────────────────────────────────────
// Deterministic Binary Codec Helpers (pure integer, bounds-checked)
// ─────────────────────────────────────────────────────────────────────────────

fn write_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn write_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn write_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn write_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn write_string(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let len = bytes.len().min(MAX_CAPSULE_STRING_BYTES);
    write_u32(out, len as u32);
    out.extend_from_slice(&bytes[..len]);
}

fn write_opt_match_pattern(out: &mut Vec<u8>, pat: &Option<MatchPattern>) {
    match pat {
        None => out.push(0),
        Some(MatchPattern::Any) => out.push(1),
        Some(MatchPattern::Exact(s)) => {
            out.push(2);
            write_string(out, s);
        }
        Some(MatchPattern::Prefix(s)) => {
            out.push(3);
            write_string(out, s);
        }
        Some(MatchPattern::Glob(s)) => {
            out.push(4);
            write_string(out, s);
        }
        Some(MatchPattern::SubstringCi(s)) => {
            out.push(5);
            write_string(out, s);
        }
    }
}

fn write_rule_action(out: &mut Vec<u8>, action: RuleAction) {
    match action {
        RuleAction::Float => out.push(0),
        RuleAction::Tile => out.push(1),
        RuleAction::PinWorkspace(ws) => {
            out.push(2);
            out.push(ws);
        }
        RuleAction::AssignScratchpad(slot) => {
            out.push(3);
            out.push(slot);
        }
        RuleAction::Opacity(op) => {
            out.push(4);
            out.push(op);
        }
        RuleAction::PreferredSize(w, h) => {
            out.push(5);
            write_u16(out, w);
            write_u16(out, h);
        }
        RuleAction::CenterOnMonitor => out.push(6),
        RuleAction::FocusStealGuard => out.push(7),
    }
}

struct Decoder<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Decoder<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn is_empty(&self) -> bool {
        self.pos == self.buf.len()
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], HotswapCapsuleError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(HotswapCapsuleError::Truncated)?;
        if end > self.buf.len() {
            return Err(HotswapCapsuleError::Truncated);
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, HotswapCapsuleError> {
        Ok(self.take(1)?[0])
    }

    fn read_bool(&mut self) -> Result<bool, HotswapCapsuleError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(HotswapCapsuleError::InvalidEncoding),
        }
    }

    fn read_u16(&mut self) -> Result<u16, HotswapCapsuleError> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, HotswapCapsuleError> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    fn read_i32(&mut self) -> Result<i32, HotswapCapsuleError> {
        let s = self.take(4)?;
        Ok(i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, HotswapCapsuleError> {
        let s = self.take(8)?;
        Ok(u64::from_le_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }

    fn read_string(&mut self) -> Result<String, HotswapCapsuleError> {
        let len = self.read_u32()? as usize;
        if len > MAX_CAPSULE_STRING_BYTES {
            return Err(HotswapCapsuleError::BoundsExceeded);
        }
        let raw = self.take(len)?;
        let s = core::str::from_utf8(raw).map_err(|_| HotswapCapsuleError::InvalidEncoding)?;
        Ok(String::from(s))
    }

    fn read_opt_match_pattern(&mut self) -> Result<Option<MatchPattern>, HotswapCapsuleError> {
        match self.read_u8()? {
            0 => Ok(None),
            1 => Ok(Some(MatchPattern::Any)),
            2 => Ok(Some(MatchPattern::Exact(self.read_string()?))),
            3 => Ok(Some(MatchPattern::Prefix(self.read_string()?))),
            4 => Ok(Some(MatchPattern::Glob(self.read_string()?))),
            5 => Ok(Some(MatchPattern::SubstringCi(self.read_string()?))),
            _ => Err(HotswapCapsuleError::InvalidEncoding),
        }
    }

    fn read_rule_action(&mut self) -> Result<RuleAction, HotswapCapsuleError> {
        match self.read_u8()? {
            0 => Ok(RuleAction::Float),
            1 => Ok(RuleAction::Tile),
            2 => Ok(RuleAction::PinWorkspace(self.read_u8()?)),
            3 => Ok(RuleAction::AssignScratchpad(self.read_u8()?)),
            4 => Ok(RuleAction::Opacity(self.read_u8()?)),
            5 => {
                let w = self.read_u16()?;
                let h = self.read_u16()?;
                Ok(RuleAction::PreferredSize(w, h))
            }
            6 => Ok(RuleAction::CenterOnMonitor),
            7 => Ok(RuleAction::FocusStealGuard),
            _ => Err(HotswapCapsuleError::InvalidEncoding),
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Unit Tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DesktopChord, HubAction};

    #[test]
    fn sha256_matches_fips_180_4_test_vectors() {
        // Empty input
        let empty = sha256(b"");
        assert_eq!(
            empty,
            [
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99,
                0x6f, 0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95,
                0x99, 0x1b, 0x78, 0x52, 0xb8, 0x55,
            ]
        );

        // "abc"
        let abc = sha256(b"abc");
        assert_eq!(
            abc,
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d,
                0xae, 0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10,
                0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
            ]
        );
    }

    #[test]
    fn multi_workspace_and_focus_stack_zero_drop_preservation() {
        let mut src = DesktopHub::new(2560, 1440, 1_000);
        let extra = src.spaces.create(Some("Kernel Lab")).unwrap();
        assert_eq!(extra, 4);
        assert_eq!(
            src.dispatch_desktop_chord(DesktopChord::SuperSpace(2), 1_050),
            HubAction::SpaceSwitched { index: 2 }
        );

        src.register_window(
            DesktopWindow::tiled(101, 11, "Spindle", "Kernel Log", 0, 1280, 720),
            true,
        );
        src.register_window(
            DesktopWindow::floating(
                202,
                22,
                "Quil",
                "Design Spec",
                2,
                session_restore::Rect::new(160, 120, 960, 640),
            ),
            true,
        );
        src.register_window(
            DesktopWindow::tiled(303, 33, "Kaleidoscope", "Docs Fullscreen", 4, 2560, 1440),
            true,
        );
        // Focus window 202 so MRU stack is [202, 303, 101]
        assert!(src.focus_window(202));

        let capsule = export_shell_state(&src, 2_000);
        assert_eq!(capsule.workspaces.len(), 5);
        assert_eq!(capsule.active_workspace_id, 2);
        assert_eq!(capsule.windows.len(), 3);
        assert_eq!(capsule.windows[0].window_id, 202);
        assert_eq!(capsule.windows[0].owner_pd, 22);
        assert!(capsule.windows[0].floating);
        assert_eq!(capsule.windows[1].window_id, 303);
        assert!(capsule.windows[1].fullscreen);
        assert_eq!(capsule.windows[2].window_id, 101);

        // Round-trip through raw binary wire bytes and hydrate into a fresh DesktopHub
        let wire = capsule.to_bytes();
        let mut dst = DesktopHub::new(1920, 1080, 3_000);
        let report = hydrate_shell_state_bytes(&mut dst, &wire, 3_000)
            .expect("valid hotswap capsule must hydrate cleanly");

        assert_eq!(report.workspaces_restored, 5);
        assert_eq!(report.active_workspace_id, 2);
        assert_eq!(report.windows_restored, 3);
        assert_eq!(report.focused_window_id, Some(202));
        assert!(!report.session_locked);
        assert!(!dst.is_locked());
        assert_eq!(dst.spaces.active_index(), 2);
        assert_eq!(dst.spaces.get(4).unwrap().name(), "Kernel Lab");
        assert_eq!(dst.windows().len(), 3);

        let mut mru = [0u64; 3];
        assert_eq!(dst.switcher.mru_ids(&mut mru), 3);
        assert_eq!(mru, [202, 303, 101]);

        let w202 = dst.windows().iter().find(|w| w.id == 202).unwrap();
        assert_eq!(
            w202.floating_rect,
            Some(session_restore::Rect::new(160, 120, 960, 640))
        );
    }

    #[test]
    fn locked_session_stays_locked_across_hotswap_while_preserving_windows() {
        let mut src = DesktopHub::new(1920, 1080, 1_000);
        src.register_window(
            DesktopWindow::tiled(77, 7, "Spindle", "Secret Session", 1, 1200, 800),
            true,
        );
        src.lock.set_idle_timeout_ms(120_000);
        src.lock.set_allow_media_controls(true);
        src.lock.set_notification_privacy(NotificationPrivacy::HideAll);
        assert_eq!(
            src.dispatch_desktop_chord(DesktopChord::SuperL, 1_500),
            HubAction::Locked
        );
        assert!(src.is_locked());

        let capsule = export_shell_state(&src, 1_600);
        assert!(capsule.lock_state.session_locked);
        assert_eq!(capsule.lock_state.locked_at_ms, Some(1_500));

        // Hydrate into a brand-new unlocked DesktopHub -> MUST boot locked!
        let mut dst = DesktopHub::new(1920, 1080, 2_000);
        assert!(!dst.is_locked());
        let report = hydrate_shell_state(&mut dst, &capsule, 2_000)
            .expect("locked capsule must hydrate cleanly");

        assert!(report.session_locked);
        assert!(dst.is_locked());
        assert_eq!(dst.windows().len(), 1);
        assert_eq!(dst.switcher.focused(), Some(77));
        assert_eq!(dst.lock.idle_timeout_ms(), 120_000);
        assert!(dst.lock.allow_media_controls());
        assert_eq!(dst.lock.notification_privacy(), NotificationPrivacy::HideAll);
        // Desktop chords must remain fenced while locked.
        assert_eq!(
            dst.dispatch_desktop_chord(DesktopChord::SuperV, 2_100),
            HubAction::LockedOut
        );
    }

    #[test]
    fn corrupt_and_truncated_capsules_fail_closed_with_session_locked() {
        // 1. Truncated payload
        let mut dst1 = DesktopHub::new(1920, 1080, 1_000);
        assert!(!dst1.is_locked());
        let err1 = hydrate_shell_state_bytes(&mut dst1, b"SXHS0001short", 1_100).unwrap_err();
        assert_eq!(err1, HotswapCapsuleError::Truncated);
        assert!(dst1.is_locked(), "truncated capsule MUST fail-closed locked");

        // 2. Bad magic header
        let mut dst2 = DesktopHub::new(1920, 1080, 1_000);
        let bad_magic = [0xAAu8; 64];
        let err2 = hydrate_shell_state_bytes(&mut dst2, &bad_magic, 1_200).unwrap_err();
        assert_eq!(err2, HotswapCapsuleError::InvalidMagic);
        assert!(dst2.is_locked(), "invalid magic MUST fail-closed locked");

        // 3. Unsupported schema version (even with valid SHA-256 over tampered version!)
        let src = DesktopHub::new(1920, 1080, 1_000);
        let mut bad_ver = export_shell_state(&src, 1_250);
        bad_ver.schema_version = 99;
        bad_ver.seal();
        let mut dst3 = DesktopHub::new(1920, 1080, 1_300);
        let err3 = hydrate_shell_state(&mut dst3, &bad_ver, 1_300).unwrap_err();
        assert_eq!(err3, HotswapCapsuleError::UnsupportedSchemaVersion(99));
        assert!(dst3.is_locked(), "unsupported schema MUST fail-closed locked");
    }

    #[test]
    fn sha256_tamper_attempt_to_unlock_locked_capsule_is_refused_and_locked() {
        let mut src = DesktopHub::new(1920, 1080, 1_000);
        src.dispatch_desktop_chord(DesktopChord::SuperL, 1_100);
        let mut capsule = export_shell_state(&src, 1_200);
        let mut wire = capsule.to_bytes();

        // Attempt 1: In-memory struct tamper flipping session_locked true -> false
        capsule.lock_state.session_locked = false;
        let mut dst_mem = DesktopHub::new(1920, 1080, 2_000);
        assert!(!dst_mem.is_locked());
        let err_mem = hydrate_shell_state(&mut dst_mem, &capsule, 2_000).unwrap_err();
        assert_eq!(err_mem, HotswapCapsuleError::DigestMismatch);
        assert!(
            dst_mem.is_locked(),
            "in-memory SHA-256 tamper MUST fail-closed locked"
        );

        // Attempt 2: Single-bit flip in serialized capsule body
        wire[16] ^= 0x01;
        let mut dst_wire = DesktopHub::new(1920, 1080, 2_100);
        assert!(!dst_wire.is_locked());
        let err_wire = hydrate_shell_state_bytes(&mut dst_wire, &wire, 2_100).unwrap_err();
        assert_eq!(err_wire, HotswapCapsuleError::DigestMismatch);
        assert!(
            dst_wire.is_locked(),
            "wire-byte SHA-256 tamper MUST fail-closed locked"
        );
    }

    #[test]
    fn active_window_rules_preserved_and_evaluated_identically_after_hotswap() {
        let mut src = DesktopHub::new(1920, 1080, 1_000);
        src.window_rules.add_rule(
            WindowRule::new(0, "float-spindle-dialogs", MatchSpec::app_exact("Spindle"))
                .with_priority(20)
                .with_actions(&[
                    RuleAction::Float,
                    RuleAction::PreferredSize(800, 500),
                    RuleAction::CenterOnMonitor,
                    RuleAction::PinWorkspace(3),
                    RuleAction::FocusStealGuard,
                ]),
        );
        src.window_rules.add_rule(
            WindowRule::new(0, "pip-opacity", MatchSpec::title_contains_ci("Picture"))
                .with_priority(10)
                .with_actions(&[RuleAction::Opacity(230), RuleAction::AssignScratchpad(1)]),
        );

        let wire = export_shell_state(&src, 1_500).to_bytes();
        let mut dst = DesktopHub::new(1920, 1080, 2_000);
        let report = hydrate_shell_state_bytes(&mut dst, &wire, 2_000).unwrap();
        assert_eq!(report.window_rules_restored, 2);
        assert_eq!(dst.window_rules.len(), 2);

        let mut win = DesktopWindow::tiled(901, 9, "Spindle", "Preferences", 0, 1200, 800);
        let actions = dst.apply_window_rules(&mut win);
        assert!(actions.is_floating());
        assert!(actions.blocks_focus_steal());
        assert_eq!(win.space, 3);
        assert_eq!(
            win.floating_rect,
            Some(session_restore::Rect::new(560, 290, 800, 500))
        );
    }

    #[test]
    fn oobe_completion_and_wcag_aa_accent_tokens_preserved_across_hotswap() {
        let mut src = DesktopHub::new(1920, 1080, 1_000);
        src.oobe.set_language_keymap("en_US", "us-colemak");
        src.oobe
            .set_display_theme(150, WallpaperAccent::TokyoNight)
            .unwrap();
        src.oobe.set_collar_profile(CollarTrustProfile::Strict);
        while src.oobe.current_step() != OobeStep::Ready {
            src.oobe.next_step().unwrap();
        }
        src.oobe.finish().unwrap();

        src.dispatch_ui_command(
            ShellUiCommand::ApplyWcagAccent {
                primary_rgb: 0x88_C0_D0,
                surface_rgb: 0x2E_34_40,
                on_accent_rgb: 0x1A_1D_23,
                contrast_x100: 620,
            },
            1_200,
        )
        .unwrap();

        let wire = export_shell_state(&src, 1_500).to_bytes();
        let mut dst = DesktopHub::new(1920, 1080, 2_000);
        let report = hydrate_shell_state_bytes(&mut dst, &wire, 2_000).unwrap();

        assert!(report.oobe_completed);
        assert!(report.accent_wcag_aa_verified);
        assert!(dst.oobe.is_finished());
        assert_eq!(dst.oobe.config().language, "en_US");
        assert_eq!(dst.oobe.config().keymap, "us-colemak");
        assert_eq!(dst.oobe.config().display_scale_percent, 150);
        assert_eq!(dst.oobe.config().collar_profile, CollarTrustProfile::Strict);
        assert_eq!(
            dst.oobe.config().wallpaper_accent,
            WallpaperAccent::TokyoNight
        );

        let accent = dst.accent_theme_tokens();
        assert_eq!(accent.primary_rgb, 0x88_C0_D0);
        assert_eq!(accent.surface_rgb, 0x2E_34_40);
        assert_eq!(accent.contrast_x100, 620);
        assert!(accent.is_wcag_aa_compliant());
    }

    #[test]
    fn trusted_x9_continuity_peers_preserved_and_untrusted_excluded() {
        let mut src = DesktopHub::new(1920, 1080, 1_000);
        src.continuity
            .register_peer(X9Peer::new(
                10,
                "SilkPad Pro",
                X9DeviceClass::Tablet,
                Some(ScreenEdge::Right),
                true,
                1_000,
            ))
            .unwrap();
        src.continuity
            .register_peer(X9Peer::new(
                11,
                "StudioBook",
                X9DeviceClass::Laptop,
                Some(ScreenEdge::Left),
                true,
                1_050,
            ))
            .unwrap();
        src.continuity
            .register_peer(X9Peer::new(
                99,
                "GuestPhone",
                X9DeviceClass::Phone,
                None,
                false,
                1_100,
            ))
            .unwrap();

        let capsule = export_shell_state(&src, 1_500);
        assert_eq!(capsule.trusted_x9_peers.len(), 2);
        assert!(capsule.trusted_x9_peers.iter().all(|p| p.trusted));

        let wire = capsule.to_bytes();
        let mut dst = DesktopHub::new(1920, 1080, 2_000);
        let report = hydrate_shell_state_bytes(&mut dst, &wire, 2_000).unwrap();
        assert_eq!(report.trusted_x9_peers_restored, 2);
        assert_eq!(dst.continuity.peers().len(), 2);
        assert_eq!(dst.continuity_summary().trusted_peers, 2);
        assert!(dst.continuity.peers().iter().any(|p| p.id == 10 && p.screen_edge == Some(ScreenEdge::Right)));
        assert!(dst.continuity.peers().iter().any(|p| p.id == 11 && p.screen_edge == Some(ScreenEdge::Left)));
        assert!(!dst.continuity.peers().iter().any(|p| p.id == 99));
    }

    #[test]
    fn already_locked_target_hub_cannot_be_unlocked_by_unlocked_capsule() {
        let src = DesktopHub::new(1920, 1080, 1_000);
        let unlocked_capsule = export_shell_state(&src, 1_200);
        assert!(!unlocked_capsule.lock_state.session_locked);

        let mut locked_dst = DesktopHub::new(1920, 1080, 2_000);
        locked_dst.dispatch_desktop_chord(DesktopChord::SuperL, 2_050);
        assert!(locked_dst.is_locked());

        let report = hydrate_shell_state(&mut locked_dst, &unlocked_capsule, 2_100).unwrap();
        assert!(
            report.session_locked && locked_dst.is_locked(),
            "hydration must never unlock an already-locked DesktopHub"
        );
    }

    #[test]
    fn canonical_terminology_audit_zero_banned_terms() {
        let src = DesktopHub::new(1920, 1080, 1_000);
        let capsule = export_shell_state(&src, 1_100);
        let mut dst = DesktopHub::new(1920, 1080, 1_200);
        let report = hydrate_shell_state(&mut dst, &capsule, 1_200).unwrap();

        let mut all_strings = capsule.collect_ui_strings();
        all_strings.extend(report.collect_ui_strings());
        let joined = all_strings.join(" | ");
        let lower = joined.to_ascii_lowercase();

        // Canonical SexOS terms must be present
        assert!(lower.contains("hotswap"), "expected canonical term `hotswap`");
        assert!(lower.contains("graft"), "expected canonical term `graft`");
        assert!(lower.contains("prune"), "expected canonical term `prune`");
        assert!(joined.contains("Reboot"), "expected canonical term `Reboot`");

        // Zero banned terms
        for banned in ["sudo", "uid 0", "hotwire", "inject"] {
            assert!(
                !lower.contains(banned),
                "forbidden non-canonical term `{banned}` found in UI strings: {joined}"
            );
        }
    }
}
