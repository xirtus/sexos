// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable Workspace Session Restore for Silk Shell.
//!
//! Captures a `SessionSnapshot` of the user's desktop across `Reboot` and `hotswap`:
//! - Active Space index and ordered Space names
//! - Open windows (`app_id`, target `space`, `Tiled` vs `Floating(Rect)`, `focused`)
//! - Named scratchpad state (`name`, `app_id`, `visible`, `rect`)
//!
//! Provides deterministic line-based serialization (`encode_session` / `decode_session`)
//! protected by a 64-bit FNV-1a integrity tag, and safe clamping to current screen
//! bounds on restore (`clamp_to_bounds` / `restore_session`).
//!
//! Host-testable directly with:
//! `rustc --edition 2021 --test servers/silk-shell/src/session_restore.rs -o /tmp/session_restore_test && /tmp/session_restore_test`

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

/// Serialization format version header.
pub const FORMAT_HEADER: &str = "SXSESS 1";

/// Maximum Spaces accepted during decode (matches `spaces_mgr::MAX_SPACES`).
pub const MAX_SPACES: usize = 16;

/// Maximum open windows accepted during decode.
pub const MAX_WINDOWS: usize = 128;

/// Maximum scratchpad entries accepted during decode.
pub const MAX_SCRATCHPADS: usize = 16;

/// FNV-1a 64-bit offset basis.
const FNV1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a 64-bit prime.
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Compute the 64-bit FNV-1a hash of `bytes`.
#[inline]
pub const fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = FNV1A_OFFSET_BASIS;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(FNV1A_PRIME);
        i += 1;
    }
    hash
}

/// Axis-aligned rectangle in desktop pixel coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    /// Clamp this rectangle so it fits completely inside `bounds`.
    /// Width and height are clamped to `1..=bounds.w.max(1)` and `1..=bounds.h.max(1)`.
    pub fn clamp_inside(self, bounds: Rect) -> Rect {
        let bw = bounds.w.max(1);
        let bh = bounds.h.max(1);
        let w = self.w.clamp(1, bw);
        let h = self.h.clamp(1, bh);
        let max_x = bounds.x.saturating_add(bw.saturating_sub(w) as i32);
        let max_y = bounds.y.saturating_add(bh.saturating_sub(h) as i32);
        let x = self.x.clamp(bounds.x, max_x);
        let y = self.y.clamp(bounds.y, max_y);
        Rect { x, y, w, h }
    }
}

/// Window layout placement captured in a session snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowPlacement {
    /// Managed by the active Space's tiling layout.
    Tiled,
    /// Free-floating at an explicit desktop rectangle.
    Floating(Rect),
}

/// Open window record captured in a session snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowSnapshot {
    pub app_id: String,
    pub space: usize,
    pub placement: WindowPlacement,
    pub focused: bool,
}

/// Scratchpad entry captured in a session snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScratchpadSnapshot {
    pub name: String,
    pub app_id: String,
    pub visible: bool,
    pub rect: Rect,
}

/// Complete serializable desktop session state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub active_space: usize,
    pub space_names: Vec<String>,
    pub windows: Vec<WindowSnapshot>,
    pub scratchpads: Vec<ScratchpadSnapshot>,
}

impl SessionSnapshot {
    /// Create an empty snapshot with no Spaces, windows, or scratchpads.
    pub const fn new() -> Self {
        Self {
            active_space: 0,
            space_names: Vec::new(),
            windows: Vec::new(),
            scratchpads: Vec::new(),
        }
    }

    /// Clamp all indices and geometries so the snapshot is safe to apply on `screen`
    /// after a `Reboot`, `hotswap`, or monitor resolution change.
    pub fn clamp_to_bounds(&mut self, screen: Rect) {
        let safe_screen = Rect::new(screen.x, screen.y, screen.w.max(1), screen.h.max(1));

        if self.space_names.is_empty() {
            self.space_names.push(String::from("Main"));
        }
        let max_space = self.space_names.len() - 1;
        if self.active_space > max_space {
            self.active_space = max_space;
        }

        // First pass: clamp Space indices and floating rects.
        for win in &mut self.windows {
            if win.space > max_space {
                win.space = max_space;
            }
            if let WindowPlacement::Floating(r) = win.placement {
                win.placement = WindowPlacement::Floating(r.clamp_inside(safe_screen));
            }
        }

        // Ensure at most one window is marked focused (preferring a focused window on
        // `active_space`, otherwise the first focused window).
        let preferred_focus = self
            .windows
            .iter()
            .position(|w| w.focused && w.space == self.active_space)
            .or_else(|| self.windows.iter().position(|w| w.focused));
        for (idx, win) in self.windows.iter_mut().enumerate() {
            win.focused = preferred_focus == Some(idx);
        }

        for sp in &mut self.scratchpads {
            sp.rect = sp.rect.clamp_inside(safe_screen);
        }
    }

    /// Return a clamped copy of this snapshot for `screen`.
    pub fn clamped_to_bounds(&self, screen: Rect) -> Self {
        let mut copy = self.clone();
        copy.clamp_to_bounds(screen);
        copy
    }
}

/// Errors produced by `decode_session` and `restore_session`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// Input was empty or did not start with `FORMAT_HEADER`.
    BadHeader,
    /// A record line was malformed or had invalid numeric/escape syntax.
    MalformedLine(usize),
    /// A section exceeded its safety capacity (`MAX_SPACES`, `MAX_WINDOWS`, `MAX_SCRATCHPADS`).
    LimitExceeded,
    /// Input ended without an `FNV1A` integrity tag line.
    MissingChecksum,
    /// Non-empty lines appeared after the `FNV1A` integrity tag.
    TrailingData,
    /// Computed FNV-1a tag did not match the recorded tag.
    ChecksumMismatch { expected: u64, actual: u64 },
}

/// Percent-encode ASCII whitespace, control bytes, and `%` so every token is a single
/// space-delimited field on one line while preserving arbitrary UTF-8.
fn write_escaped(s: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for ch in s.chars() {
        if ch.is_ascii() {
            let b = ch as u8;
            if b == b'%' || b <= 0x20 || b == 0x7f {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            } else {
                out.push(ch);
            }
        } else {
            out.push(ch);
        }
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn unescape_token(tok: &str) -> Option<String> {
    let bytes = tok.as_bytes();
    let mut raw = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            raw.push((hi << 4) | lo);
            i += 3;
        } else {
            raw.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(raw).ok()
}

/// Deterministically serialize `snapshot` into a line-based payload ending with
/// an `FNV1A <16-hex>` integrity tag.
pub fn encode_session(snapshot: &SessionSnapshot) -> String {
    let mut body = String::new();
    let _ = writeln!(body, "{FORMAT_HEADER}");
    let _ = writeln!(body, "ACTIVE {}", snapshot.active_space);

    for name in &snapshot.space_names {
        body.push_str("SPACE ");
        write_escaped(name, &mut body);
        body.push('\n');
    }

    for win in &snapshot.windows {
        body.push_str("WIN ");
        write_escaped(&win.app_id, &mut body);
        let focused = if win.focused { 1u8 } else { 0u8 };
        match win.placement {
            WindowPlacement::Tiled => {
                let _ = writeln!(body, " {} T {}", win.space, focused);
            }
            WindowPlacement::Floating(r) => {
                let _ = writeln!(
                    body,
                    " {} F {} {} {} {} {}",
                    win.space, r.x, r.y, r.w, r.h, focused
                );
            }
        }
    }

    for sp in &snapshot.scratchpads {
        body.push_str("SCRATCH ");
        write_escaped(&sp.name, &mut body);
        body.push(' ');
        write_escaped(&sp.app_id, &mut body);
        let vis = if sp.visible { 1u8 } else { 0u8 };
        let _ = writeln!(
            body,
            " {} {} {} {} {}",
            vis, sp.rect.x, sp.rect.y, sp.rect.w, sp.rect.h
        );
    }

    let tag = fnv1a_64(body.as_bytes());
    let _ = writeln!(body, "FNV1A {:016x}", tag);
    body
}

fn parse_bool_bit(tok: &str) -> Option<bool> {
    match tok {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

fn parse_hex_u64(tok: &str) -> Option<u64> {
    if tok.len() != 16 {
        return None;
    }
    u64::from_str_radix(tok, 16).ok()
}

/// Decode a line-based session payload and verify its FNV-1a integrity tag.
pub fn decode_session(input: &str) -> Result<SessionSnapshot, DecodeError> {
    let mut lines = input.split('\n').enumerate().peekable();

    let Some((_, first)) = lines.next() else {
        return Err(DecodeError::BadHeader);
    };
    if first.trim_end_matches('\r') != FORMAT_HEADER {
        return Err(DecodeError::BadHeader);
    }

    // Track byte offset of the payload preceding the `FNV1A` line so we verify
    // the exact canonical bytes hashed by `encode_session`.
    let mut hashed = String::new();
    hashed.push_str(FORMAT_HEADER);
    hashed.push('\n');

    let mut snap = SessionSnapshot::new();
    let mut checksum_verified = false;

    while let Some((line_idx, raw_line)) = lines.next() {
        let line = raw_line.trim_end_matches('\r');
        // Handle trailing newline after the final `FNV1A` line.
        if line.is_empty() && lines.peek().is_none() {
            break;
        }
        if checksum_verified {
            return Err(DecodeError::TrailingData);
        }

        if let Some(rest) = line.strip_prefix("FNV1A ") {
            let expected = parse_hex_u64(rest).ok_or(DecodeError::MalformedLine(line_idx))?;
            let actual = fnv1a_64(hashed.as_bytes());
            if actual != expected {
                return Err(DecodeError::ChecksumMismatch { expected, actual });
            }
            checksum_verified = true;
            continue;
        }

        // Accumulate this payload line into the FNV-1a input.
        hashed.push_str(line);
        hashed.push('\n');

        let mut parts = line.split(' ');
        let Some(tag) = parts.next() else {
            return Err(DecodeError::MalformedLine(line_idx));
        };

        match tag {
            "ACTIVE" => {
                let Some(val) = parts.next() else {
                    return Err(DecodeError::MalformedLine(line_idx));
                };
                if parts.next().is_some() {
                    return Err(DecodeError::MalformedLine(line_idx));
                }
                snap.active_space = val
                    .parse::<usize>()
                    .map_err(|_| DecodeError::MalformedLine(line_idx))?;
            }
            "SPACE" => {
                if snap.space_names.len() >= MAX_SPACES {
                    return Err(DecodeError::LimitExceeded);
                }
                let Some(name_tok) = parts.next() else {
                    return Err(DecodeError::MalformedLine(line_idx));
                };
                if parts.next().is_some() {
                    return Err(DecodeError::MalformedLine(line_idx));
                }
                let name = unescape_token(name_tok).ok_or(DecodeError::MalformedLine(line_idx))?;
                snap.space_names.push(name);
            }
            "WIN" => {
                if snap.windows.len() >= MAX_WINDOWS {
                    return Err(DecodeError::LimitExceeded);
                }
                let app_tok = parts.next().ok_or(DecodeError::MalformedLine(line_idx))?;
                let space_tok = parts.next().ok_or(DecodeError::MalformedLine(line_idx))?;
                let mode_tok = parts.next().ok_or(DecodeError::MalformedLine(line_idx))?;

                let app_id = unescape_token(app_tok).ok_or(DecodeError::MalformedLine(line_idx))?;
                let space = space_tok
                    .parse::<usize>()
                    .map_err(|_| DecodeError::MalformedLine(line_idx))?;

                let (placement, focused_tok) = match mode_tok {
                    "T" => {
                        let f = parts.next().ok_or(DecodeError::MalformedLine(line_idx))?;
                        (WindowPlacement::Tiled, f)
                    }
                    "F" => {
                        let x = parts
                            .next()
                            .ok_or(DecodeError::MalformedLine(line_idx))?
                            .parse::<i32>()
                            .map_err(|_| DecodeError::MalformedLine(line_idx))?;
                        let y = parts
                            .next()
                            .ok_or(DecodeError::MalformedLine(line_idx))?
                            .parse::<i32>()
                            .map_err(|_| DecodeError::MalformedLine(line_idx))?;
                        let w = parts
                            .next()
                            .ok_or(DecodeError::MalformedLine(line_idx))?
                            .parse::<u32>()
                            .map_err(|_| DecodeError::MalformedLine(line_idx))?;
                        let h = parts
                            .next()
                            .ok_or(DecodeError::MalformedLine(line_idx))?
                            .parse::<u32>()
                            .map_err(|_| DecodeError::MalformedLine(line_idx))?;
                        let f = parts.next().ok_or(DecodeError::MalformedLine(line_idx))?;
                        (WindowPlacement::Floating(Rect::new(x, y, w, h)), f)
                    }
                    _ => return Err(DecodeError::MalformedLine(line_idx)),
                };
                if parts.next().is_some() {
                    return Err(DecodeError::MalformedLine(line_idx));
                }
                let focused =
                    parse_bool_bit(focused_tok).ok_or(DecodeError::MalformedLine(line_idx))?;
                snap.windows.push(WindowSnapshot {
                    app_id,
                    space,
                    placement,
                    focused,
                });
            }
            "SCRATCH" => {
                if snap.scratchpads.len() >= MAX_SCRATCHPADS {
                    return Err(DecodeError::LimitExceeded);
                }
                let name_tok = parts.next().ok_or(DecodeError::MalformedLine(line_idx))?;
                let app_tok = parts.next().ok_or(DecodeError::MalformedLine(line_idx))?;
                let vis_tok = parts.next().ok_or(DecodeError::MalformedLine(line_idx))?;
                let x = parts
                    .next()
                    .ok_or(DecodeError::MalformedLine(line_idx))?
                    .parse::<i32>()
                    .map_err(|_| DecodeError::MalformedLine(line_idx))?;
                let y = parts
                    .next()
                    .ok_or(DecodeError::MalformedLine(line_idx))?
                    .parse::<i32>()
                    .map_err(|_| DecodeError::MalformedLine(line_idx))?;
                let w = parts
                    .next()
                    .ok_or(DecodeError::MalformedLine(line_idx))?
                    .parse::<u32>()
                    .map_err(|_| DecodeError::MalformedLine(line_idx))?;
                let h = parts
                    .next()
                    .ok_or(DecodeError::MalformedLine(line_idx))?
                    .parse::<u32>()
                    .map_err(|_| DecodeError::MalformedLine(line_idx))?;
                if parts.next().is_some() {
                    return Err(DecodeError::MalformedLine(line_idx));
                }
                let name = unescape_token(name_tok).ok_or(DecodeError::MalformedLine(line_idx))?;
                let app_id = unescape_token(app_tok).ok_or(DecodeError::MalformedLine(line_idx))?;
                let visible = parse_bool_bit(vis_tok).ok_or(DecodeError::MalformedLine(line_idx))?;
                snap.scratchpads.push(ScratchpadSnapshot {
                    name,
                    app_id,
                    visible,
                    rect: Rect::new(x, y, w, h),
                });
            }
            _ => return Err(DecodeError::MalformedLine(line_idx)),
        }
    }

    if !checksum_verified {
        return Err(DecodeError::MissingChecksum);
    }
    Ok(snap)
}

/// Decode a serialized session and clamp all Space indices and geometries to
/// `screen` (for safe restore across `Reboot` or `hotswap`).
pub fn restore_session(input: &str, screen: Rect) -> Result<SessionSnapshot, DecodeError> {
    let mut snap = decode_session(input)?;
    snap.clamp_to_bounds(screen);
    Ok(snap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_snapshot() -> SessionSnapshot {
        SessionSnapshot {
            active_space: 1,
            space_names: vec![
                String::from("Main"),
                String::from("Code & Lab"),
                String::from("Web 100%"),
                String::from("Media"),
            ],
            windows: vec![
                WindowSnapshot {
                    app_id: String::from("spindle"),
                    space: 0,
                    placement: WindowPlacement::Tiled,
                    focused: false,
                },
                WindowSnapshot {
                    app_id: String::from("quil"),
                    space: 1,
                    placement: WindowPlacement::Floating(Rect::new(120, 80, 960, 640)),
                    focused: true,
                },
                WindowSnapshot {
                    app_id: String::from("jot notes\nline2"),
                    space: 2,
                    placement: WindowPlacement::Tiled,
                    focused: false,
                },
            ],
            scratchpads: vec![
                ScratchpadSnapshot {
                    name: String::from("dropdown spindle"),
                    app_id: String::from("spindle"),
                    visible: true,
                    rect: Rect::new(240, 12, 800, 420),
                },
                ScratchpadSnapshot {
                    name: String::from("vegavis"),
                    app_id: String::from("vegavis"),
                    visible: false,
                    rect: Rect::new(300, 150, 600, 500),
                },
            ],
        }
    }

    #[test]
    fn roundtrip_and_determinism() {
        let snap = sample_snapshot();
        let enc1 = encode_session(&snap);
        let enc2 = encode_session(&snap);
        assert_eq!(enc1, enc2, "encoding must be deterministic");
        assert!(enc1.starts_with("SXSESS 1\n"));
        assert!(enc1.contains("FNV1A "));

        let dec = decode_session(&enc1).expect("decode must succeed");
        assert_eq!(dec, snap);
    }

    #[test]
    fn integrity_tag_rejects_tampering_and_truncation() {
        let enc = encode_session(&sample_snapshot());

        // Tamper a single byte in the payload.
        let tampered = enc.replacen("ACTIVE 1", "ACTIVE 2", 1);
        assert!(matches!(
            decode_session(&tampered),
            Err(DecodeError::ChecksumMismatch { .. })
        ));

        // Strip the FNV1A line.
        let no_tag = enc.rsplit_once("FNV1A ").unwrap().0;
        assert_eq!(decode_session(no_tag), Err(DecodeError::MissingChecksum));

        // Append trailing junk after FNV1A.
        let mut with_trailing = enc.clone();
        with_trailing.push_str("SPACE Sneaky\n");
        assert_eq!(decode_session(&with_trailing), Err(DecodeError::TrailingData));

        // Wrong header.
        let bad_hdr = enc.replacen("SXSESS 1", "SXSESS 99", 1);
        assert_eq!(decode_session(&bad_hdr), Err(DecodeError::BadHeader));
    }

    #[test]
    fn clamp_to_bounds_handles_smaller_monitor_and_invalid_indices() {
        let mut snap = SessionSnapshot {
            active_space: 9,
            space_names: vec![String::from("Main"), String::from("Code")],
            windows: vec![
                WindowSnapshot {
                    app_id: String::from("kaleidoscope"),
                    space: 7,
                    placement: WindowPlacement::Floating(Rect::new(2500, 1400, 1600, 900)),
                    focused: true,
                },
                WindowSnapshot {
                    app_id: String::from("qupid"),
                    space: 1,
                    placement: WindowPlacement::Floating(Rect::new(-200, -50, 400, 300)),
                    focused: true,
                },
            ],
            scratchpads: vec![ScratchpadSnapshot {
                name: String::from("drop"),
                app_id: String::from("spindle"),
                visible: true,
                rect: Rect::new(1900, 1100, 1400, 800),
            }],
        };

        let encoded = encode_session(&snap);
        let screen = Rect::new(0, 32, 1280, 688);
        let restored = restore_session(&encoded, screen).expect("restore must succeed");

        assert_eq!(restored.active_space, 1);
        assert_eq!(restored.windows[0].space, 1);
        assert_eq!(
            restored.windows[0].placement,
            WindowPlacement::Floating(Rect::new(0, 32, 1280, 688))
        );
        assert_eq!(
            restored.windows[1].placement,
            WindowPlacement::Floating(Rect::new(0, 32, 400, 300))
        );
        // Only one window may remain focused.
        assert_eq!(
            restored.windows.iter().filter(|w| w.focused).count(),
            1
        );
        assert_eq!(restored.scratchpads[0].rect, Rect::new(0, 32, 1280, 688));

        // Direct in-place clamp matches `restore_session`.
        snap.clamp_to_bounds(screen);
        assert_eq!(snap, restored);
    }

    #[test]
    fn empty_session_roundtrip_and_default_space_on_restore() {
        let empty = SessionSnapshot::new();
        let encoded = encode_session(&empty);
        let decoded = decode_session(&encoded).expect("empty decode");
        assert_eq!(decoded, empty);

        let restored = restore_session(&encoded, Rect::new(0, 0, 1920, 1080)).expect("restore");
        assert_eq!(restored.active_space, 0);
        assert_eq!(restored.space_names, vec![String::from("Main")]);
    }
}
