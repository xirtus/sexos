// SPDX-License-Identifier: GPL-3.0-only
//! Editorial production tools: Footage Notes, Split-Screen B-Roll, Motion Graphics,
//! YouTube Chapter Generator, and X9 `SXP9` remote laptop-to-desktop edit delta packets.
//!
//! Designed for `no_std` + `alloc` + `#![forbid(unsafe_code)]`:
//! - [`FootageNote`] & [`FootageNoteBook`]: timestamped pre-edit raw footage annotations.
//! - [`generate_split_screen_layout`]: deterministic 50/50, 70/30, top/bottom, and PiP
//!   B-roll layout generator.
//! - [`MotionGraphicSpec`] & [`TitleKeyframe`]: declarative animated lower-thirds and titles
//!   with cubic easing interpolation.
//! - [`generate_youtube_chapters`]: formats `00:00 Intro\n...` enforcing YouTube's `00:00`
//!   start and `>= 10s` minimum chapter duration rules.
//! - [`X9EditDeltaPacket`]: binary `SXP9` remote edit delta packet with IEEE CRC32 integrity
//!   verification for laptop-to-desktop Splicy sessions.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// 1. Timestamped Pre-Edit Raw Footage Notes
// ---------------------------------------------------------------------------

/// Category tag for pre-edit raw footage notes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteCategory {
    GoodTake,
    BRollCue,
    FixInPost,
    Highlight,
    ChapterMarker,
    General,
}

/// Timestamped pre-edit annotation attached to raw source footage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FootageNote {
    pub id: u64,
    pub media_id: u32,
    pub timestamp_ms: u64,
    pub duration_ms: u64,
    pub category: NoteCategory,
    pub author: String,
    pub text: String,
    pub resolved: bool,
}

/// Ordered notebook of raw footage annotations.
#[derive(Clone, Debug, Default)]
pub struct FootageNoteBook {
    next_id: u64,
    notes: Vec<FootageNote>,
}

impl FootageNoteBook {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            notes: Vec::new(),
        }
    }

    pub fn add(
        &mut self,
        media_id: u32,
        timestamp_ms: u64,
        duration_ms: u64,
        category: NoteCategory,
        author: &str,
        text: &str,
    ) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.notes.push(FootageNote {
            id,
            media_id,
            timestamp_ms,
            duration_ms,
            category,
            author: author.to_string(),
            text: text.to_string(),
            resolved: false,
        });
        self.notes.sort_by_key(|n| (n.timestamp_ms, n.id));
        id
    }

    pub fn resolve(&mut self, id: u64) -> bool {
        if let Some(n) = self.notes.iter_mut().find(|n| n.id == id) {
            n.resolved = true;
            true
        } else {
            false
        }
    }

    pub fn notes_in_range(&self, start_ms: u64, end_ms: u64) -> Vec<&FootageNote> {
        self.notes
            .iter()
            .filter(|n| n.timestamp_ms >= start_ms && n.timestamp_ms <= end_ms)
            .collect()
    }

    pub fn notes_by_category(&self, category: NoteCategory) -> Vec<&FootageNote> {
        self.notes
            .iter()
            .filter(|n| n.category == category)
            .collect()
    }

    pub fn all(&self) -> &[FootageNote] {
        &self.notes
    }
}

// ---------------------------------------------------------------------------
// 2. Split-Screen / PiP B-Roll Layout Generator
// ---------------------------------------------------------------------------

/// Supported split-screen and Picture-in-Picture B-roll layout modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitLayoutKind {
    SideBySide50_50,
    TopBottom50_50,
    SideBySide70_30,
    PipTopRight,
    PipBottomRight,
    PipBottomLeft,
    PipTopLeft,
}

/// Positioned video pane rectangle on the output canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub z_index: u8,
    pub border_px: u16,
    pub corner_radius_px: u16,
}

/// Generated split-screen / PiP layout for A-roll (primary) and B-roll (secondary).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitScreenLayout {
    pub kind: SplitLayoutKind,
    pub canvas_w: u32,
    pub canvas_h: u32,
    pub primary_a_roll: PaneRect,
    pub secondary_b_roll: PaneRect,
}

/// Generate a deterministic split-screen or PiP layout inside `canvas_w x canvas_h`.
pub fn generate_split_screen_layout(
    kind: SplitLayoutKind,
    canvas_w: u32,
    canvas_h: u32,
    gutter_px: u32,
    margin_px: u32,
) -> SplitScreenLayout {
    let cw = canvas_w.max(16);
    let ch = canvas_h.max(16);
    let g = gutter_px.min(cw / 4).min(ch / 4);
    let m = margin_px.min(cw / 4).min(ch / 4);

    let (primary, secondary) = match kind {
        SplitLayoutKind::SideBySide50_50 => {
            let half_w = cw.saturating_sub(g) / 2;
            (
                PaneRect {
                    x: 0,
                    y: 0,
                    width: half_w,
                    height: ch,
                    z_index: 0,
                    border_px: 0,
                    corner_radius_px: 0,
                },
                PaneRect {
                    x: (half_w + g) as i32,
                    y: 0,
                    width: cw.saturating_sub(half_w + g),
                    height: ch,
                    z_index: 1,
                    border_px: 0,
                    corner_radius_px: 0,
                },
            )
        }
        SplitLayoutKind::TopBottom50_50 => {
            let half_h = ch.saturating_sub(g) / 2;
            (
                PaneRect {
                    x: 0,
                    y: 0,
                    width: cw,
                    height: half_h,
                    z_index: 0,
                    border_px: 0,
                    corner_radius_px: 0,
                },
                PaneRect {
                    x: 0,
                    y: (half_h + g) as i32,
                    width: cw,
                    height: ch.saturating_sub(half_h + g),
                    z_index: 1,
                    border_px: 0,
                    corner_radius_px: 0,
                },
            )
        }
        SplitLayoutKind::SideBySide70_30 => {
            let usable_w = cw.saturating_sub(g);
            let left_w = (usable_w * 70) / 100;
            let right_w = usable_w.saturating_sub(left_w);
            (
                PaneRect {
                    x: 0,
                    y: 0,
                    width: left_w,
                    height: ch,
                    z_index: 0,
                    border_px: 0,
                    corner_radius_px: 0,
                },
                PaneRect {
                    x: (left_w + g) as i32,
                    y: 0,
                    width: right_w,
                    height: ch,
                    z_index: 1,
                    border_px: 0,
                    corner_radius_px: 0,
                },
            )
        }
        SplitLayoutKind::PipTopRight
        | SplitLayoutKind::PipBottomRight
        | SplitLayoutKind::PipBottomLeft
        | SplitLayoutKind::PipTopLeft => {
            let pip_w = ((cw * 32) / 100).max(16);
            let pip_h = ((ch * 32) / 100).max(16);
            let (px, py) = match kind {
                SplitLayoutKind::PipTopRight => (cw.saturating_sub(pip_w + m) as i32, m as i32),
                SplitLayoutKind::PipBottomRight => (
                    cw.saturating_sub(pip_w + m) as i32,
                    ch.saturating_sub(pip_h + m) as i32,
                ),
                SplitLayoutKind::PipBottomLeft => (m as i32, ch.saturating_sub(pip_h + m) as i32),
                SplitLayoutKind::PipTopLeft => (m as i32, m as i32),
                _ => (m as i32, m as i32),
            };
            (
                PaneRect {
                    x: 0,
                    y: 0,
                    width: cw,
                    height: ch,
                    z_index: 0,
                    border_px: 0,
                    corner_radius_px: 0,
                },
                PaneRect {
                    x: px,
                    y: py,
                    width: pip_w,
                    height: pip_h,
                    z_index: 2,
                    border_px: 3,
                    corner_radius_px: 14,
                },
            )
        }
    };

    SplitScreenLayout {
        kind,
        canvas_w: cw,
        canvas_h: ch,
        primary_a_roll: primary,
        secondary_b_roll: secondary,
    }
}

// ---------------------------------------------------------------------------
// 3. Declarative Animated Lower-Third / Title Keyframes
// ---------------------------------------------------------------------------

/// Interpolation curve between two motion-graphic keyframes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Easing {
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
}

impl Easing {
    pub fn eval(self, t: f32) -> f32 {
        let u = if t < 0.0 {
            0.0
        } else if t > 1.0 {
            1.0
        } else {
            t
        };
        match self {
            Self::Linear => u,
            Self::EaseIn => u * u * u,
            Self::EaseOut => {
                let inv = 1.0 - u;
                1.0 - inv * inv * inv
            }
            Self::EaseInOut => {
                if u < 0.5 {
                    4.0 * u * u * u
                } else {
                    let f = -2.0 * u + 2.0;
                    1.0 - (f * f * f) * 0.5
                }
            }
        }
    }
}

/// Single keyframe for a declarative animated title or lower-third.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TitleKeyframe {
    /// Time offset relative to `MotionGraphicSpec::start_ms`.
    pub time_offset_ms: u64,
    /// Normalized anchor X (`0.0..=1.0`, may go slightly outside during slide-in).
    pub x_norm: f32,
    /// Normalized anchor Y (`0.0..=1.0`).
    pub y_norm: f32,
    /// Opacity in `[0.0, 1.0]`.
    pub opacity: f32,
    /// Uniform scale multiplier (`1.0` = nominal).
    pub scale: f32,
    pub easing: Easing,
}

/// Evaluated transform state of a motion graphic at a timeline timestamp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SampledGraphicState {
    pub x_norm: f32,
    pub y_norm: f32,
    pub opacity: f32,
    pub scale: f32,
}

/// Declarative animated lower-third or title graphic specification.
#[derive(Clone, Debug, PartialEq)]
pub struct MotionGraphicSpec {
    pub id: u64,
    pub title: String,
    pub subtitle: String,
    pub start_ms: u64,
    pub duration_ms: u64,
    pub keyframes: Vec<TitleKeyframe>,
}

impl MotionGraphicSpec {
    /// Build a standard slide-in / hold / slide-out lower-third animation preset.
    pub fn lower_third_preset(
        id: u64,
        title: &str,
        subtitle: &str,
        start_ms: u64,
        duration_ms: u64,
    ) -> Self {
        let dur = duration_ms.max(600);
        let in_ms = (dur / 6).clamp(200, 450);
        let out_start = dur.saturating_sub(in_ms);
        Self {
            id,
            title: title.to_string(),
            subtitle: subtitle.to_string(),
            start_ms,
            duration_ms: dur,
            keyframes: alloc::vec![
                TitleKeyframe {
                    time_offset_ms: 0,
                    x_norm: -0.15,
                    y_norm: 0.82,
                    opacity: 0.0,
                    scale: 0.94,
                    easing: Easing::EaseOut,
                },
                TitleKeyframe {
                    time_offset_ms: in_ms,
                    x_norm: 0.06,
                    y_norm: 0.82,
                    opacity: 1.0,
                    scale: 1.0,
                    easing: Easing::Linear,
                },
                TitleKeyframe {
                    time_offset_ms: out_start,
                    x_norm: 0.06,
                    y_norm: 0.82,
                    opacity: 1.0,
                    scale: 1.0,
                    easing: Easing::EaseIn,
                },
                TitleKeyframe {
                    time_offset_ms: dur,
                    x_norm: -0.15,
                    y_norm: 0.82,
                    opacity: 0.0,
                    scale: 0.94,
                    easing: Easing::Linear,
                },
            ],
        }
    }

    /// Sample the interpolated graphic state at absolute timeline timestamp `time_ms`.
    /// Returns `None` outside `[start_ms, start_ms + duration_ms]`.
    pub fn sample_at(&self, time_ms: u64) -> Option<SampledGraphicState> {
        let end_ms = self.start_ms.saturating_add(self.duration_ms);
        if time_ms < self.start_ms || time_ms > end_ms || self.keyframes.is_empty() {
            return None;
        }
        let local = time_ms - self.start_ms;
        if local <= self.keyframes[0].time_offset_ms {
            let k = self.keyframes[0];
            return Some(SampledGraphicState {
                x_norm: k.x_norm,
                y_norm: k.y_norm,
                opacity: k.opacity,
                scale: k.scale,
            });
        }
        let last = self.keyframes[self.keyframes.len() - 1];
        if local >= last.time_offset_ms {
            return Some(SampledGraphicState {
                x_norm: last.x_norm,
                y_norm: last.y_norm,
                opacity: last.opacity,
                scale: last.scale,
            });
        }

        for w in self.keyframes.windows(2) {
            let a = w[0];
            let b = w[1];
            if local >= a.time_offset_ms && local <= b.time_offset_ms {
                let span = (b.time_offset_ms - a.time_offset_ms).max(1) as f32;
                let t_lin = (local - a.time_offset_ms) as f32 / span;
                let t = a.easing.eval(t_lin);
                return Some(SampledGraphicState {
                    x_norm: a.x_norm + (b.x_norm - a.x_norm) * t,
                    y_norm: a.y_norm + (b.y_norm - a.y_norm) * t,
                    opacity: a.opacity + (b.opacity - a.opacity) * t,
                    scale: a.scale + (b.scale - a.scale) * t,
                });
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// 4. YouTube Chapter Generator (00:00 start & >= 10s rule)
// ---------------------------------------------------------------------------

/// Minimum chapter span enforced by YouTube (`10` seconds).
pub const YOUTUBE_MIN_CHAPTER_GAP_MS: u64 = 10_000;

/// Single chapter marker on the timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChapterMarker {
    pub timestamp_ms: u64,
    pub title: String,
}

/// Validation errors for YouTube chapter formatting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YouTubeChapterError {
    Empty,
    FirstNotZero,
    SpanTooShort { index: usize, gap_s: u64 },
}

/// Format milliseconds as `MM:SS` (or `H:MM:SS` if `>= 1 hour`).
pub fn format_chapter_timestamp(timestamp_ms: u64, force_hours: bool) -> String {
    let total_s = timestamp_ms / 1_000;
    let h = total_s / 3600;
    let m = (total_s % 3600) / 60;
    let s = total_s % 60;
    if force_hours || h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Generate a YouTube description chapter block (`00:00 Intro\n...`), enforcing:
/// - First chapter starts at `00:00` (`timestamp_ms == 0`).
/// - Every consecutive chapter is separated by at least `10` seconds (`>= 10_000 ms`).
///
/// When `auto_fix` is `true`, inserts `00:00 Intro` if missing and drops chapters closer
/// than 10 seconds to the previous accepted chapter. When `false`, returns strict errors.
pub fn generate_youtube_chapters(
    markers: &[ChapterMarker],
    auto_fix: bool,
) -> Result<String, YouTubeChapterError> {
    if markers.is_empty() {
        return Err(YouTubeChapterError::Empty);
    }

    let mut sorted = markers.to_vec();
    sorted.sort_by_key(|m| m.timestamp_ms);

    let mut cleaned: Vec<ChapterMarker> = Vec::with_capacity(sorted.len() + 1);
    if sorted[0].timestamp_ms != 0 {
        if auto_fix {
            cleaned.push(ChapterMarker {
                timestamp_ms: 0,
                title: "Intro".to_string(),
            });
        } else {
            return Err(YouTubeChapterError::FirstNotZero);
        }
    }

    for (idx, m) in sorted.into_iter().enumerate() {
        let title = m.title.trim();
        let clean_title = if title.is_empty() {
            format!("Chapter {}", cleaned.len() + 1)
        } else {
            title.replace('\n', " ")
        };

        if let Some(prev) = cleaned.last() {
            let gap_ms = m.timestamp_ms.saturating_sub(prev.timestamp_ms);
            if gap_ms < YOUTUBE_MIN_CHAPTER_GAP_MS {
                if auto_fix {
                    continue;
                } else {
                    return Err(YouTubeChapterError::SpanTooShort {
                        index: idx,
                        gap_s: gap_ms / 1_000,
                    });
                }
            }
        }
        cleaned.push(ChapterMarker {
            timestamp_ms: m.timestamp_ms,
            title: clean_title,
        });
    }

    let force_hours = cleaned
        .last()
        .is_some_and(|c| c.timestamp_ms >= 3_600_000);
    let mut lines = Vec::with_capacity(cleaned.len());
    for c in &cleaned {
        lines.push(format!(
            "{} {}",
            format_chapter_timestamp(c.timestamp_ms, force_hours),
            c.title
        ));
    }
    Ok(lines.join("\n"))
}

// ---------------------------------------------------------------------------
// 5. X9 `SXP9` Remote Laptop-to-Desktop Project Edit Delta Packet
// ---------------------------------------------------------------------------

/// 4-byte wire magic for X9 Splicy remote project edit delta packets.
pub const SXP9_MAGIC: [u8; 4] = *b"SXP9";
/// Current `SXP9` wire protocol version.
pub const SXP9_VERSION: u16 = 1;

/// Atomic remote editorial delta operation carried inside an [`X9EditDeltaPacket`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteEditOp {
    CutRange {
        media_id: u32,
        start_ms: u64,
        end_ms: u64,
    },
    ApplyBrandStyle {
        style_name: String,
    },
    AddNote {
        media_id: u32,
        timestamp_ms: u64,
        text: String,
    },
    SetChapter {
        timestamp_ms: u64,
        title: String,
    },
    UpdateCrop {
        frame_index: u32,
        x: u16,
        y: u16,
        width: u16,
        height: u16,
    },
}

/// Errors returned when decoding an `SXP9` remote delta packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X9PacketError {
    TooShort,
    InvalidMagic,
    UnsupportedVersion(u16),
    ChecksumMismatch { expected: u32, actual: u32 },
    UnknownOpcode(u8),
    InvalidUtf8,
    TruncatedPayload,
}

/// X9 `SXP9` laptop-to-desktop project edit delta packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct X9EditDeltaPacket {
    pub project_id: u64,
    pub base_revision: u64,
    pub target_revision: u64,
    pub ops: Vec<RemoteEditOp>,
}

/// Standard IEEE 802.3 CRC32 (tableless bitwise implementation, `no_std` + safe).
fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn push_str(buf: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let len = bytes.len().min(u16::MAX as usize) as u16;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(&bytes[..len as usize]);
}

fn read_bytes<'a>(data: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8], X9PacketError> {
    if *pos + n > data.len() {
        return Err(X9PacketError::TruncatedPayload);
    }
    let slice = &data[*pos..*pos + n];
    *pos += n;
    Ok(slice)
}

fn read_u16(data: &[u8], pos: &mut usize) -> Result<u16, X9PacketError> {
    let b = read_bytes(data, pos, 2)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32(data: &[u8], pos: &mut usize) -> Result<u32, X9PacketError> {
    let b = read_bytes(data, pos, 4)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_u64(data: &[u8], pos: &mut usize) -> Result<u64, X9PacketError> {
    let b = read_bytes(data, pos, 8)?;
    Ok(u64::from_le_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}

fn read_str(data: &[u8], pos: &mut usize) -> Result<String, X9PacketError> {
    let len = read_u16(data, pos)? as usize;
    let b = read_bytes(data, pos, len)?;
    let s = core::str::from_utf8(b).map_err(|_| X9PacketError::InvalidUtf8)?;
    Ok(s.to_string())
}

impl X9EditDeltaPacket {
    /// Encode packet to binary `SXP9` wire format with trailing IEEE CRC32.
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(64 + self.ops.len() * 24);
        buf.extend_from_slice(&SXP9_MAGIC);
        buf.extend_from_slice(&SXP9_VERSION.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // reserved flags
        buf.extend_from_slice(&self.project_id.to_le_bytes());
        buf.extend_from_slice(&self.base_revision.to_le_bytes());
        buf.extend_from_slice(&self.target_revision.to_le_bytes());
        buf.extend_from_slice(&(self.ops.len() as u32).to_le_bytes());

        for op in &self.ops {
            match op {
                RemoteEditOp::CutRange {
                    media_id,
                    start_ms,
                    end_ms,
                } => {
                    buf.push(1);
                    buf.extend_from_slice(&media_id.to_le_bytes());
                    buf.extend_from_slice(&start_ms.to_le_bytes());
                    buf.extend_from_slice(&end_ms.to_le_bytes());
                }
                RemoteEditOp::ApplyBrandStyle { style_name } => {
                    buf.push(2);
                    push_str(&mut buf, style_name);
                }
                RemoteEditOp::AddNote {
                    media_id,
                    timestamp_ms,
                    text,
                } => {
                    buf.push(3);
                    buf.extend_from_slice(&media_id.to_le_bytes());
                    buf.extend_from_slice(&timestamp_ms.to_le_bytes());
                    push_str(&mut buf, text);
                }
                RemoteEditOp::SetChapter {
                    timestamp_ms,
                    title,
                } => {
                    buf.push(4);
                    buf.extend_from_slice(&timestamp_ms.to_le_bytes());
                    push_str(&mut buf, title);
                }
                RemoteEditOp::UpdateCrop {
                    frame_index,
                    x,
                    y,
                    width,
                    height,
                } => {
                    buf.push(5);
                    buf.extend_from_slice(&frame_index.to_le_bytes());
                    buf.extend_from_slice(&x.to_le_bytes());
                    buf.extend_from_slice(&y.to_le_bytes());
                    buf.extend_from_slice(&width.to_le_bytes());
                    buf.extend_from_slice(&height.to_le_bytes());
                }
            }
        }

        let crc = crc32_ieee(&buf);
        buf.extend_from_slice(&crc.to_le_bytes());
        buf
    }

    /// Decode and verify an `SXP9` binary wire packet.
    pub fn decode(bytes: &[u8]) -> Result<Self, X9PacketError> {
        // Minimum size: 4 magic + 2 ver + 2 flags + 24 ids/revs + 4 op_count + 4 crc = 40 bytes.
        if bytes.len() < 40 {
            return Err(X9PacketError::TooShort);
        }
        let body = &bytes[..bytes.len() - 4];
        let crc_bytes = &bytes[bytes.len() - 4..];
        let expected_crc = u32::from_le_bytes([
            crc_bytes[0],
            crc_bytes[1],
            crc_bytes[2],
            crc_bytes[3],
        ]);
        let actual_crc = crc32_ieee(body);
        if expected_crc != actual_crc {
            return Err(X9PacketError::ChecksumMismatch {
                expected: expected_crc,
                actual: actual_crc,
            });
        }

        let mut pos = 0usize;
        let magic = read_bytes(body, &mut pos, 4)?;
        if magic != SXP9_MAGIC {
            return Err(X9PacketError::InvalidMagic);
        }
        let version = read_u16(body, &mut pos)?;
        if version != SXP9_VERSION {
            return Err(X9PacketError::UnsupportedVersion(version));
        }
        let _flags = read_u16(body, &mut pos)?;
        let project_id = read_u64(body, &mut pos)?;
        let base_revision = read_u64(body, &mut pos)?;
        let target_revision = read_u64(body, &mut pos)?;
        let op_count = read_u32(body, &mut pos)? as usize;

        let mut ops = Vec::with_capacity(op_count.min(4096));
        for _ in 0..op_count {
            let opcode = read_bytes(body, &mut pos, 1)?[0];
            let op = match opcode {
                1 => RemoteEditOp::CutRange {
                    media_id: read_u32(body, &mut pos)?,
                    start_ms: read_u64(body, &mut pos)?,
                    end_ms: read_u64(body, &mut pos)?,
                },
                2 => RemoteEditOp::ApplyBrandStyle {
                    style_name: read_str(body, &mut pos)?,
                },
                3 => RemoteEditOp::AddNote {
                    media_id: read_u32(body, &mut pos)?,
                    timestamp_ms: read_u64(body, &mut pos)?,
                    text: read_str(body, &mut pos)?,
                },
                4 => RemoteEditOp::SetChapter {
                    timestamp_ms: read_u64(body, &mut pos)?,
                    title: read_str(body, &mut pos)?,
                },
                5 => RemoteEditOp::UpdateCrop {
                    frame_index: read_u32(body, &mut pos)?,
                    x: read_u16(body, &mut pos)?,
                    y: read_u16(body, &mut pos)?,
                    width: read_u16(body, &mut pos)?,
                    height: read_u16(body, &mut pos)?,
                },
                other => return Err(X9PacketError::UnknownOpcode(other)),
            };
            ops.push(op);
        }

        Ok(Self {
            project_id,
            base_revision,
            target_revision,
            ops,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn footage_notes_and_split_screen_layouts_work_cleanly() {
        let mut book = FootageNoteBook::new();
        let n1 = book.add(
            1,
            12_500,
            2_000,
            NoteCategory::BRollCue,
            "Alex",
            "Insert overhead desk shot here",
        );
        let _n2 = book.add(
            1,
            4_000,
            1_000,
            NoteCategory::GoodTake,
            "Alex",
            "Cleanest hook delivery",
        );
        assert_eq!(book.all()[0].timestamp_ms, 4_000);
        assert_eq!(book.notes_by_category(NoteCategory::BRollCue).len(), 1);
        assert!(book.resolve(n1));
        assert!(book.notes_in_range(10_000, 15_000)[0].resolved);

        let side = generate_split_screen_layout(SplitLayoutKind::SideBySide50_50, 1920, 1080, 12, 0);
        assert_eq!(side.primary_a_roll.width, 954);
        assert_eq!(side.secondary_b_roll.x, 966);
        assert_eq!(side.secondary_b_roll.width, 954);

        let pip = generate_split_screen_layout(SplitLayoutKind::PipBottomRight, 1920, 1080, 0, 32);
        assert_eq!(pip.primary_a_roll.width, 1920);
        assert!(pip.secondary_b_roll.z_index > pip.primary_a_roll.z_index);
        assert_eq!(
            pip.secondary_b_roll.x as u32 + pip.secondary_b_roll.width + 32,
            1920
        );
    }

    #[test]
    fn motion_graphic_lower_third_interpolates_smoothly() {
        let gfx = MotionGraphicSpec::lower_third_preset(1, "Ada Lovelace", "Lead Engineer", 10_000, 3_000);
        assert!(gfx.sample_at(9_999).is_none());
        assert!(gfx.sample_at(13_001).is_none());

        let start = gfx.sample_at(10_000).unwrap();
        assert!(start.opacity < 0.01);

        let mid = gfx.sample_at(11_500).unwrap();
        assert!((mid.opacity - 1.0).abs() < 1e-5);
        assert!((mid.x_norm - 0.06).abs() < 1e-5);
        assert!((mid.scale - 1.0).abs() < 1e-5);

        let end = gfx.sample_at(13_000).unwrap();
        assert!(end.opacity < 0.01);
    }

    #[test]
    fn youtube_chapter_generator_enforces_zero_start_and_ten_second_rule() {
        let markers = vec![
            ChapterMarker {
                timestamp_ms: 15_000,
                title: "Setup".to_string(),
            },
            ChapterMarker {
                timestamp_ms: 20_000, // only 5s after Setup -> invalid in strict mode
                title: "Too Close".to_string(),
            },
            ChapterMarker {
                timestamp_ms: 75_000,
                title: "Demo".to_string(),
            },
        ];

        assert_eq!(
            generate_youtube_chapters(&markers, false),
            Err(YouTubeChapterError::FirstNotZero)
        );

        let fixed = generate_youtube_chapters(&markers, true).expect("auto_fix succeeds");
        assert_eq!(fixed, "00:00 Intro\n00:15 Setup\n01:15 Demo");

        // Strict mode passes when valid.
        let valid = vec![
            ChapterMarker {
                timestamp_ms: 0,
                title: "Intro".to_string(),
            },
            ChapterMarker {
                timestamp_ms: 10_000,
                title: "Part 1".to_string(),
            },
            ChapterMarker {
                timestamp_ms: 3_665_000,
                title: "Hour Deep Dive".to_string(),
            },
        ];
        let formatted = generate_youtube_chapters(&valid, false).expect("valid chapters");
        assert_eq!(formatted, "0:00:00 Intro\n0:00:10 Part 1\n1:01:05 Hour Deep Dive");
    }

    #[test]
    fn x9_sxp9_remote_edit_delta_packet_round_trips_and_detects_corruption() {
        let pkt = X9EditDeltaPacket {
            project_id: 0xDEAD_BEEF_CAFE_0009,
            base_revision: 12,
            target_revision: 13,
            ops: vec![
                RemoteEditOp::CutRange {
                    media_id: 1,
                    start_ms: 1_200,
                    end_ms: 3_400,
                },
                RemoteEditOp::ApplyBrandStyle {
                    style_name: "Neon Tech".to_string(),
                },
                RemoteEditOp::AddNote {
                    media_id: 1,
                    timestamp_ms: 8_000,
                    text: "Tighten cut".to_string(),
                },
                RemoteEditOp::SetChapter {
                    timestamp_ms: 0,
                    title: "Intro".to_string(),
                },
                RemoteEditOp::UpdateCrop {
                    frame_index: 42,
                    x: 656,
                    y: 0,
                    width: 608,
                    height: 1080,
                },
            ],
        };

        let mut wire = pkt.encode();
        assert_eq!(&wire[0..4], b"SXP9");
        let decoded = X9EditDeltaPacket::decode(&wire).expect("valid SXP9 packet");
        assert_eq!(decoded, pkt);

        // Flip one payload bit -> CRC32 must catch it.
        wire[14] ^= 0x01;
        assert!(matches!(
            X9EditDeltaPacket::decode(&wire),
            Err(X9PacketError::ChecksumMismatch { .. })
        ));
    }
}
