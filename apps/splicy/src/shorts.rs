// SPDX-License-Identifier: GPL-3.0-only
//! Auto Vertical 9:16 Shorts extractor and critically-damped Smart Reframer.
//!
//! Designed for `no_std` + `alloc` + `#![forbid(unsafe_code)]`:
//! - [`extract_top_shorts`]: scores candidate highlight windows (`min_s..=max_s`, default
//!   `15..=60` seconds) from word-timed transcript hooks, speaking cadence, and audio energy
//!   frames, returning the top `count` non-overlapping [`ShortCandidate`]s.
//! - [`SmartReframer`]: computes smooth critically-damped 9:16 dynamic [`CropRect`]s tracking
//!   subject/face [`SubjectAnchor`] coordinates across 16:9 frames without overshoot.

use alloc::string::String;
use alloc::vec::Vec;

use crate::ai_index::{normalize_token, IndexedWord};

const HOOK_KEYWORDS: &[&str] = &[
    "why",
    "how",
    "secret",
    "never",
    "always",
    "mistake",
    "stop",
    "best",
    "worst",
    "here's",
    "actually",
    "watch",
    "crazy",
    "truth",
    "trick",
    "fastest",
];

#[inline]
fn abs_f32(x: f32) -> f32 {
    if x < 0.0 {
        -x
    } else {
        x
    }
}

#[inline]
fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

#[inline]
fn round_u32(x: f32) -> u32 {
    if x <= 0.0 {
        0
    } else {
        (x + 0.5) as u32
    }
}

/// Configuration for automatic highlight Shorts extraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShortsConfig {
    /// Minimum short duration in seconds (default `15`).
    pub min_s: u32,
    /// Maximum short duration in seconds (default `60`).
    pub max_s: u32,
    /// Maximum number of top non-overlapping shorts to return (default `5`).
    pub count: usize,
    /// Minimum separation gap in seconds between selected shorts (default `5`).
    pub min_gap_s: u32,
}

impl Default for ShortsConfig {
    fn default() -> Self {
        Self {
            min_s: 15,
            max_s: 60,
            count: 5,
            min_gap_s: 5,
        }
    }
}

/// Scored highlight candidate clip ready for 9:16 Shorts export.
#[derive(Clone, Debug, PartialEq)]
pub struct ShortCandidate {
    pub start_ms: u64,
    pub end_ms: u64,
    /// Composite score in `[0.0, 1.0]`.
    pub score: f32,
    pub hook_score: f32,
    pub energy_score: f32,
    pub pacing_score: f32,
    /// Short opening hook preview extracted from the first few words.
    pub title_hook: String,
}

impl ShortCandidate {
    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

fn ends_sentence(text: &str) -> bool {
    let trimmed = text.trim_end_matches(['"', '\'', ')', ']']);
    trimmed.ends_with('.') || trimmed.ends_with('?') || trimmed.ends_with('!')
}

fn score_hook(words: &[IndexedWord]) -> f32 {
    if words.is_empty() {
        return 0.0;
    }
    let start = words[0].start_ms;
    let hook_end = start.saturating_add(3_500);
    let mut score = 0.25f32;
    let mut kw_hits = 0u32;
    let mut has_q_or_ex = false;
    let mut hook_word_count = 0u32;

    for w in words {
        if w.start_ms > hook_end {
            break;
        }
        hook_word_count += 1;
        if w.text.contains('?') || w.text.contains('!') {
            has_q_or_ex = true;
        }
        let norm = normalize_token(&w.text);
        if HOOK_KEYWORDS.contains(&norm.as_str()) {
            kw_hits += 1;
        }
    }

    if has_q_or_ex {
        score += 0.30;
    }
    score += (kw_hits.min(3) as f32) * 0.14;
    if hook_word_count >= 5 {
        score += 0.12;
    }
    clamp_f32(score, 0.0, 1.0)
}

fn score_energy(energy_frames_db: &[f32], frame_ms: u64, start_ms: u64, end_ms: u64) -> f32 {
    if energy_frames_db.is_empty() || frame_ms == 0 || end_ms <= start_ms {
        return 0.5;
    }
    let i0 = (start_ms / frame_ms) as usize;
    let i1 = ((end_ms / frame_ms) as usize).min(energy_frames_db.len());
    if i0 >= i1 {
        return 0.5;
    }
    let slice = &energy_frames_db[i0..i1];
    let mut sum = 0.0f32;
    let mut peak = -120.0f32;
    let mut active_frames = 0usize;
    for &db in slice {
        sum += db;
        if db > peak {
            peak = db;
        }
        if db > -32.0 {
            active_frames += 1;
        }
    }
    let mean_db = sum / (slice.len() as f32);
    // Map mean dB in [-45, -10] to [0, 1] and peak in [-30, -3] to [0, 1].
    let mean_norm = clamp_f32((mean_db + 45.0) / 35.0, 0.0, 1.0);
    let peak_norm = clamp_f32((peak + 30.0) / 27.0, 0.0, 1.0);
    let active_ratio = active_frames as f32 / (slice.len() as f32);
    clamp_f32(0.45 * mean_norm + 0.30 * peak_norm + 0.25 * active_ratio, 0.0, 1.0)
}

fn score_pacing(words: &[IndexedWord], start_ms: u64, end_ms: u64) -> f32 {
    let dur_s = (end_ms.saturating_sub(start_ms) as f32) / 1_000.0;
    if dur_s <= 0.1 || words.is_empty() {
        return 0.0;
    }
    let wps = words.len() as f32 / dur_s;
    // Ideal engaging short-form cadence: ~2.6 words/sec.
    let dist = abs_f32(wps - 2.6);
    clamp_f32(1.0 - dist / 2.6, 0.0, 1.0)
}

fn build_title_hook(words: &[IndexedWord]) -> String {
    let mut out = String::new();
    for (idx, w) in words.iter().take(8).enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        out.push_str(&w.text);
    }
    out
}

/// Extract the top `cfg.count` non-overlapping highlight Shorts (`cfg.min_s..=cfg.max_s`)
/// scored from word-timed transcript hooks, pacing, and audio energy frames.
pub fn extract_top_shorts(
    words: &[IndexedWord],
    energy_frames_db: &[f32],
    frame_ms: u64,
    cfg: ShortsConfig,
) -> Vec<ShortCandidate> {
    if words.is_empty() || cfg.count == 0 || cfg.max_s < cfg.min_s || cfg.min_s == 0 {
        return Vec::new();
    }

    let min_ms = cfg.min_s as u64 * 1_000;
    let max_ms = cfg.max_s as u64 * 1_000;
    let min_gap_ms = cfg.min_gap_s as u64 * 1_000;

    // Identify natural start boundaries: word 0, after sentence end, or after a >500ms pause.
    let mut starts = Vec::new();
    starts.push(0usize);
    for i in 1..words.len() {
        let gap = words[i].start_ms.saturating_sub(words[i - 1].end_ms);
        if ends_sentence(&words[i - 1].text) || gap >= 500 {
            starts.push(i);
        }
    }

    let mut candidates = Vec::new();
    for &s_idx in &starts {
        let start_ms = words[s_idx].start_ms;

        for e_idx in s_idx..words.len() {
            let end_ms = words[e_idx].end_ms;
            let dur = end_ms.saturating_sub(start_ms);
            if dur < min_ms {
                continue;
            }
            if dur > max_ms {
                break;
            }

            let is_boundary = e_idx + 1 == words.len()
                || ends_sentence(&words[e_idx].text)
                || words[e_idx + 1].start_ms.saturating_sub(end_ms) >= 400;
            if !is_boundary {
                continue;
            }

            let slice = &words[s_idx..=e_idx];
            let hook_score = score_hook(slice);
            let energy_score = score_energy(energy_frames_db, frame_ms, start_ms, end_ms);
            let pacing_score = score_pacing(slice, start_ms, end_ms);
            let score = clamp_f32(
                0.42 * hook_score + 0.38 * energy_score + 0.20 * pacing_score,
                0.0,
                1.0,
            );

            candidates.push(ShortCandidate {
                start_ms,
                end_ms,
                score,
                hook_score,
                energy_score,
                pacing_score,
                title_hook: build_title_hook(slice),
            });
        }
    }

    // Sort descending by score (deterministic tie-break by start_ms).
    candidates.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.start_ms.cmp(&b.start_ms))
    });

    // Greedy non-maximum suppression with `min_gap_ms` separation.
    let mut selected: Vec<ShortCandidate> = Vec::with_capacity(cfg.count);
    for cand in candidates {
        if selected.len() >= cfg.count {
            break;
        }
        let overlaps = selected.iter().any(|kept| {
            let a_start = cand.start_ms.saturating_sub(min_gap_ms);
            let a_end = cand.end_ms.saturating_add(min_gap_ms);
            a_start < kept.end_ms && kept.start_ms < a_end
        });
        if !overlaps {
            selected.push(cand);
        }
    }

    selected
}

/// Normalized subject/face anchor coordinate in `[0.0, 1.0]` at a given timestamp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SubjectAnchor {
    pub timestamp_ms: u64,
    pub center_x: f32,
    pub center_y: f32,
    pub confidence: f32,
}

/// Integer pixel crop rectangle inside a source video frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Configuration for 16:9 -> 9:16 critically-damped Smart Reframing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReframeConfig {
    pub src_width: u32,
    pub src_height: u32,
    /// Target aspect ratio numerator (default `9`).
    pub target_aspect_num: u32,
    /// Target aspect ratio denominator (default `16`).
    pub target_aspect_den: u32,
    /// Critically-damped spring time constant in seconds (default `0.35` s).
    pub smooth_time_s: f32,
    /// Frame rate of the reframed sequence (default `30.0` fps).
    pub fps: f32,
    /// Deadzone in normalized frame coordinates to suppress micro-jitter (default `0.015`).
    pub deadzone_norm: f32,
}

impl Default for ReframeConfig {
    fn default() -> Self {
        Self {
            src_width: 1920,
            src_height: 1080,
            target_aspect_num: 9,
            target_aspect_den: 16,
            smooth_time_s: 0.35,
            fps: 30.0,
            deadzone_norm: 0.015,
        }
    }
}

/// Critically-damped 1D spring state (zero-overshoot smooth camera pan).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Spring1D {
    pos: f32,
    vel: f32,
}

impl Spring1D {
    fn new(initial: f32) -> Self {
        Self {
            pos: initial,
            vel: 0.0,
        }
    }

    /// Game Programming Gems 4 analytical critically-damped spring step.
    fn step(&mut self, target: f32, smooth_time_s: f32, dt: f32) -> f32 {
        let tau = smooth_time_s.max(0.001);
        let omega = 2.0 / tau;
        let x = omega * dt;
        // Padé approximation of e^(-x): strictly monotonic, accurate to <0.1% for x < 1.
        let exp = 1.0 / (1.0 + x + 0.48 * x * x + 0.235 * x * x * x);
        let delta = self.pos - target;
        let temp = (self.vel + omega * delta) * dt;
        self.vel = (self.vel - omega * temp) * exp;
        self.pos = target + (delta + temp) * exp;
        self.pos
    }
}

/// Smart 9:16 Reframer using critically-damped spring tracking over subject/face anchors.
#[derive(Clone, Copy, Debug)]
pub struct SmartReframer {
    pub config: ReframeConfig,
}

impl SmartReframer {
    pub fn new(config: ReframeConfig) -> Self {
        Self { config }
    }

    /// Compute the crop rectangle dimensions `(width, height)` fitting `target_aspect_num:den`
    /// inside `src_width x src_height` (even-aligned for YUV420 encoders).
    pub fn crop_dimensions(&self) -> (u32, u32) {
        let sw = self.config.src_width.max(2);
        let sh = self.config.src_height.max(2);
        let num = self.config.target_aspect_num.max(1) as u64;
        let den = self.config.target_aspect_den.max(1) as u64;

        let ideal_w = (sh as u64 * num) / den;
        let (w, h) = if ideal_w <= sw as u64 {
            (ideal_w as u32, sh)
        } else {
            let ideal_h = (sw as u64 * den) / num;
            (sw, ideal_h.min(sh as u64) as u32)
        };
        // Even-align down to multiples of 2 (minimum 2).
        ((w & !1).max(2), (h & !1).max(2))
    }

    /// Sample the target anchor `(cx, cy)` at `timestamp_ms` by piecewise-linear interpolation
    /// over sorted `anchors` (ignoring anchors with `confidence <= 0.0`).
    fn sample_target(anchors: &[SubjectAnchor], timestamp_ms: u64) -> (f32, f32) {
        let valid: Vec<SubjectAnchor> = anchors
            .iter()
            .copied()
            .filter(|a| a.confidence > 0.0)
            .collect();
        if valid.is_empty() {
            return (0.5, 0.5);
        }
        if timestamp_ms <= valid[0].timestamp_ms {
            return (
                clamp_f32(valid[0].center_x, 0.0, 1.0),
                clamp_f32(valid[0].center_y, 0.0, 1.0),
            );
        }
        let last = valid[valid.len() - 1];
        if timestamp_ms >= last.timestamp_ms {
            return (
                clamp_f32(last.center_x, 0.0, 1.0),
                clamp_f32(last.center_y, 0.0, 1.0),
            );
        }
        for w in valid.windows(2) {
            if timestamp_ms >= w[0].timestamp_ms && timestamp_ms <= w[1].timestamp_ms {
                let span = (w[1].timestamp_ms - w[0].timestamp_ms).max(1) as f32;
                let t = (timestamp_ms - w[0].timestamp_ms) as f32 / span;
                let cx = w[0].center_x + (w[1].center_x - w[0].center_x) * t;
                let cy = w[0].center_y + (w[1].center_y - w[0].center_y) * t;
                return (clamp_f32(cx, 0.0, 1.0), clamp_f32(cy, 0.0, 1.0));
            }
        }
        (0.5, 0.5)
    }

    /// Generate a per-frame sequence of smooth critically-damped 9:16 [`CropRect`]s.
    pub fn reframe_sequence(
        &self,
        anchors: &[SubjectAnchor],
        total_frames: usize,
    ) -> Vec<CropRect> {
        if total_frames == 0 {
            return Vec::new();
        }
        let (crop_w, crop_h) = self.crop_dimensions();
        let max_x = self.config.src_width.saturating_sub(crop_w);
        let max_y = self.config.src_height.saturating_sub(crop_h);
        let fps = self.config.fps.max(1.0);
        let dt = 1.0 / fps;

        let mut sorted = anchors.to_vec();
        sorted.sort_by_key(|a| a.timestamp_ms);

        let (init_x, init_y) = Self::sample_target(&sorted, 0);
        let mut sx = Spring1D::new(init_x);
        let mut sy = Spring1D::new(init_y);

        let mut rects = Vec::with_capacity(total_frames);
        for frame in 0..total_frames {
            let ts_ms = ((frame as f32) * 1_000.0 / fps) as u64;
            let (tx, ty) = Self::sample_target(&sorted, ts_ms);

            let eff_tx = if abs_f32(tx - sx.pos) < self.config.deadzone_norm {
                sx.pos
            } else {
                tx
            };
            let eff_ty = if abs_f32(ty - sy.pos) < self.config.deadzone_norm {
                sy.pos
            } else {
                ty
            };

            let cx = clamp_f32(sx.step(eff_tx, self.config.smooth_time_s, dt), 0.0, 1.0);
            let cy = clamp_f32(sy.step(eff_ty, self.config.smooth_time_s, dt), 0.0, 1.0);

            let ideal_left = cx * (self.config.src_width as f32) - (crop_w as f32) * 0.5;
            let ideal_top = cy * (self.config.src_height as f32) - (crop_h as f32) * 0.5;

            let x = round_u32(clamp_f32(ideal_left, 0.0, max_x as f32)).min(max_x);
            let y = round_u32(clamp_f32(ideal_top, 0.0, max_y as f32)).min(max_y);

            rects.push(CropRect {
                x,
                y,
                width: crop_w,
                height: crop_h,
            });
        }
        rects
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn make_segment_words(start_ms: u64, tokens: &[&str], step_ms: u64) -> Vec<IndexedWord> {
        let mut out = Vec::new();
        let mut t = start_ms;
        for &tok in tokens {
            out.push(IndexedWord::new(tok, t, t + step_ms - 40, 0));
            t += step_ms;
        }
        out
    }

    #[test]
    fn extract_top_shorts_ranks_high_energy_hook_over_flat_segment() {
        // Segment 1 (0..20s): low energy, flat narrative
        let mut words = make_segment_words(
            0,
            &[
                "The", "table", "has", "four", "legs", "and", "sits", "in", "the", "corner",
                "of", "the", "quiet", "room", "every", "single", "day", "without", "moving",
                "around", "at", "all", "during", "the", "long", "afternoon", "session", "while",
                "nothing", "changes", "here", "for", "twenty", "seconds", "flat", "today.",
            ],
            550,
        );
        // Segment 2 (30..50s): strong hook + exclamation + high energy
        let seg2 = make_segment_words(
            30_000,
            &[
                "Stop!", "Here's", "the", "secret", "mistake", "why", "most", "editors", "lose",
                "hours", "every", "week?", "Watch", "how", "this", "fastest", "trick", "cuts",
                "dead", "air", "in", "one", "click", "and", "turns", "raw", "clips", "into",
                "viral", "shorts", "with", "perfect", "framing", "and", "captions", "instantly!",
            ],
            500,
        );
        words.extend(seg2);

        // Energy frames at 1000ms each: 0..25s quiet (-42 dB), 25..55s punchy (-12 dB)
        let mut energy = vec![-42.0f32; 60];
        for e in &mut energy[28..52] {
            *e = -12.0;
        }

        let cfg = ShortsConfig {
            min_s: 15,
            max_s: 60,
            count: 2,
            min_gap_s: 5,
        };
        let shorts = extract_top_shorts(&words, &energy, 1_000, cfg);
        assert_eq!(shorts.len(), 2);
        // High-energy hook segment must rank #1.
        assert!(shorts[0].start_ms >= 30_000);
        assert!(shorts[0].score > shorts[1].score);
        assert!(shorts[0].hook_score > shorts[1].hook_score);
        assert!(shorts[0].energy_score > shorts[1].energy_score);
        assert!(shorts[0].duration_ms() >= 15_000 && shorts[0].duration_ms() <= 60_000);
    }

    #[test]
    fn smart_reframer_tracks_subject_smoothly_without_overshoot_and_stays_in_bounds() {
        let cfg = ReframeConfig {
            src_width: 1920,
            src_height: 1080,
            target_aspect_num: 9,
            target_aspect_den: 16,
            smooth_time_s: 0.30,
            fps: 30.0,
            deadzone_norm: 0.0,
        };
        let reframer = SmartReframer::new(cfg);
        assert_eq!(reframer.crop_dimensions(), (606, 1080));

        // Step jump from left side (0.2) to right side (0.8) at t=500ms.
        let anchors = vec![
            SubjectAnchor {
                timestamp_ms: 0,
                center_x: 0.2,
                center_y: 0.5,
                confidence: 0.99,
            },
            SubjectAnchor {
                timestamp_ms: 499,
                center_x: 0.2,
                center_y: 0.5,
                confidence: 0.99,
            },
            SubjectAnchor {
                timestamp_ms: 500,
                center_x: 0.8,
                center_y: 0.5,
                confidence: 0.99,
            },
        ];

        let rects = reframer.reframe_sequence(&anchors, 90); // 3 seconds @ 30fps
        assert_eq!(rects.len(), 90);

        let target_right_x = ((0.8 * 1920.0) - 303.0) as u32;
        for (i, r) in rects.iter().enumerate() {
            assert_eq!(r.width, 606);
            assert_eq!(r.height, 1080);
            assert!(r.x + r.width <= 1920);
            assert!(r.y + r.height <= 1080);
            // Critically damped: never overshoots past target_right_x + 1px rounding.
            assert!(
                r.x <= target_right_x + 1,
                "frame {i} overshot: x={} > target={}",
                r.x,
                target_right_x
            );
            if i > 0 {
                // Monotonic rightward pan during step transition.
                assert!(rects[i].x >= rects[i - 1].x);
            }
        }
        // By 3 seconds, should have converged within 3 pixels of target.
        let final_x = rects.last().unwrap().x;
        assert!((final_x as i32 - target_right_x as i32).abs() <= 3);
    }
}
