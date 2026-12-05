// SPDX-License-Identifier: GPL-3.0-only
//! Text redaction for Vellum's page text model.
//!
//! Removes every character whose bounding box intersects any [`RedactionRect`] from the
//! [`TextSpan`]s it is given (rather than only drawing a box over them), splitting partly
//! covered spans so the uncovered text keeps its geometry, scrubs matching metadata,
//! checks that no removed text remains ([`verify_zero_residue`]), and records a
//! [`RedactionCertificate`] with FNV-1a and SHA-256 digests. It works on extracted spans;
//! rewriting a PDF file's content streams from them is not wired up yet.

use std::collections::BTreeMap;
use std::fmt;

/// Axis-aligned bounding rectangle in PDF page user-space (`x0 <= x1`, `y0 <= y1`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PdfRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl PdfRect {
    /// Creates a normalized rectangle where `x0 <= x1` and `y0 <= y1`.
    pub fn new(ax: f32, ay: f32, bx: f32, by: f32) -> Self {
        Self {
            x0: ax.min(bx),
            y0: ay.min(by),
            x1: ax.max(bx),
            y1: ay.max(by),
        }
    }

    pub fn width(&self) -> f32 {
        (self.x1 - self.x0).max(0.0)
    }

    pub fn height(&self) -> f32 {
        (self.y1 - self.y0).max(0.0)
    }

    /// Strict positive-area intersection so touching edges do not over-redact adjacent glyphs.
    pub fn intersects(&self, other: &Self) -> bool {
        self.x0 < other.x1 && self.x1 > other.x0 && self.y0 < other.y1 && self.y1 > other.y0
    }
}

/// A contiguous run of text positioned on a PDF page, with optional exact per-character
/// horizontal glyph bounds `(x0, x1)`. When `glyph_x_bounds` is `None`, character boxes
/// are derived by uniform linear subdivision across `[rect.x0, rect.x1]`.
#[derive(Clone, Debug, PartialEq)]
pub struct TextSpan {
    pub text: String,
    pub rect: PdfRect,
    pub glyph_x_bounds: Option<Vec<(f32, f32)>>,
}

impl TextSpan {
    pub fn new(text: impl Into<String>, rect: PdfRect) -> Self {
        Self {
            text: text.into(),
            rect,
            glyph_x_bounds: None,
        }
    }

    pub fn with_glyph_bounds(
        text: impl Into<String>,
        rect: PdfRect,
        glyph_x_bounds: Vec<(f32, f32)>,
    ) -> Self {
        Self {
            text: text.into(),
            rect,
            glyph_x_bounds: Some(glyph_x_bounds),
        }
    }

    /// Returns per-character `(char, PdfRect)` geometry for every Unicode scalar in `self.text`.
    pub fn char_boxes(&self) -> Vec<(char, PdfRect)> {
        let chars: Vec<char> = self.text.chars().collect();
        if chars.is_empty() {
            return Vec::new();
        }
        if let Some(bounds) = &self.glyph_x_bounds {
            if bounds.len() == chars.len() {
                return chars
                    .into_iter()
                    .zip(bounds.iter().copied())
                    .map(|(ch, (gx0, gx1))| (ch, PdfRect::new(gx0, self.rect.y0, gx1, self.rect.y1)))
                    .collect();
            }
        }
        let len = chars.len();
        let n = len as f32;
        let step = self.rect.width() / n;
        chars
            .into_iter()
            .enumerate()
            .map(|(i, ch)| {
                let cx0 = self.rect.x0 + step * (i as f32);
                let cx1 = if i + 1 == len {
                    self.rect.x1
                } else {
                    self.rect.x0 + step * ((i + 1) as f32)
                };
                (ch, PdfRect::new(cx0, self.rect.y0, cx1, self.rect.y1))
            })
            .collect()
    }
}

/// Extracted text and metadata model for a single PDF page.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfPageTextLayer {
    pub page: u32,
    pub spans: Vec<TextSpan>,
    pub metadata: BTreeMap<String, String>,
}

impl PdfPageTextLayer {
    pub fn new(page: u32) -> Self {
        Self {
            page,
            spans: Vec::new(),
            metadata: BTreeMap::new(),
        }
    }

    pub fn with_spans(page: u32, spans: Vec<TextSpan>) -> Self {
        Self {
            page,
            spans,
            metadata: BTreeMap::new(),
        }
    }

    pub fn add_span(&mut self, span: TextSpan) {
        self.spans.push(span);
    }

    pub fn set_metadata(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.metadata.insert(key.into(), value.into());
    }

    /// Concatenates all surviving span text on this page.
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for span in &self.spans {
            out.push_str(&span.text);
        }
        out
    }

    /// Deterministic canonical serialization used for cryptographic content hashing.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"VELLUM-PAGE-V1\n");
        buf.extend_from_slice(&self.page.to_le_bytes());
        buf.extend_from_slice(&(self.spans.len() as u64).to_le_bytes());
        for span in &self.spans {
            buf.extend_from_slice(&(span.text.len() as u64).to_le_bytes());
            buf.extend_from_slice(span.text.as_bytes());
            buf.extend_from_slice(&span.rect.x0.to_bits().to_le_bytes());
            buf.extend_from_slice(&span.rect.y0.to_bits().to_le_bytes());
            buf.extend_from_slice(&span.rect.x1.to_bits().to_le_bytes());
            buf.extend_from_slice(&span.rect.y1.to_bits().to_le_bytes());
        }
        buf.extend_from_slice(&(self.metadata.len() as u64).to_le_bytes());
        for (k, v) in &self.metadata {
            buf.extend_from_slice(&(k.len() as u64).to_le_bytes());
            buf.extend_from_slice(k.as_bytes());
            buf.extend_from_slice(&(v.len() as u64).to_le_bytes());
            buf.extend_from_slice(v.as_bytes());
        }
        buf
    }
}

/// A rectangular redaction target on a specific PDF page.
#[derive(Clone, Debug, PartialEq)]
pub struct RedactionRect {
    pub page: u32,
    pub rect: PdfRect,
    pub reason: Option<String>,
}

impl RedactionRect {
    pub fn new(page: u32, rect: PdfRect, reason: Option<String>) -> Self {
        Self { page, rect, reason }
    }
}

/// Tamper-evident cryptographic audit certificate proving redaction occurred.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedactionCertificate {
    pub page: u32,
    pub pre_redaction_fnv64: u64,
    pub post_redaction_fnv64: u64,
    pub pre_redaction_sha256: String,
    pub post_redaction_sha256: String,
    pub redacted_rect_count: usize,
    pub stripped_span_count: usize,
    pub split_span_count: usize,
    pub stripped_char_count: usize,
    pub scrubbed_metadata_keys: usize,
    pub timestamp_utc: String,
    /// SHA-256 digest binding all certificate fields above so tampering is detectable.
    pub certificate_sha256: String,
}

impl RedactionCertificate {
    fn compute_seal(&self) -> String {
        let payload = format!(
            "VELLUM-REDACT-CERT-V1|page={}|pre_fnv={:016x}|post_fnv={:016x}|pre_sha={}|post_sha={}|rects={}|stripped_spans={}|split_spans={}|stripped_chars={}|scrubbed_meta={}|ts={}",
            self.page,
            self.pre_redaction_fnv64,
            self.post_redaction_fnv64,
            self.pre_redaction_sha256,
            self.post_redaction_sha256,
            self.redacted_rect_count,
            self.stripped_span_count,
            self.split_span_count,
            self.stripped_char_count,
            self.scrubbed_metadata_keys,
            self.timestamp_utc,
        );
        sha256_hex(payload.as_bytes())
    }

    /// Recomputes the certificate's SHA-256 seal and verifies no field was tampered with.
    pub fn verify_integrity(&self) -> bool {
        self.certificate_sha256 == self.compute_seal()
    }
}

/// Output of a redaction pass: the permanently redacted page layer, audit summary,
/// and tamper-evident [`RedactionCertificate`].
#[derive(Clone, Debug, PartialEq)]
pub struct RedactionReport {
    pub redacted_layer: PdfPageTextLayer,
    /// In-memory list of physically removed substrings (for caller verification only;
    /// never persisted into `redacted_layer`).
    pub removed_fragments: Vec<String>,
    pub certificate: RedactionCertificate,
}

/// Describes a leaked substring or surviving glyph found by [`verify_zero_residue`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResidueLeak {
    SpanText {
        span_index: usize,
        forbidden: String,
    },
    CrossSpanText {
        forbidden: String,
    },
    MetadataKey {
        key: String,
        forbidden: String,
    },
    MetadataValue {
        key: String,
        forbidden: String,
    },
    IntersectingGlyph {
        span_index: usize,
        char_index: usize,
        glyph: char,
    },
}

impl fmt::Display for ResidueLeak {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SpanText {
                span_index,
                forbidden,
            } => write!(f, "forbidden substring '{forbidden}' found in span {span_index}"),
            Self::CrossSpanText { forbidden } => {
                write!(f, "forbidden substring '{forbidden}' found across spans")
            }
            Self::MetadataKey { key, forbidden } => {
                write!(f, "forbidden substring '{forbidden}' found in metadata key '{key}'")
            }
            Self::MetadataValue { key, forbidden } => {
                write!(
                    f,
                    "forbidden substring '{forbidden}' found in metadata value for '{key}'"
                )
            }
            Self::IntersectingGlyph {
                span_index,
                char_index,
                glyph,
            } => write!(
                f,
                "glyph '{glyph}' at span {span_index}[{char_index}] still intersects a redaction rect"
            ),
        }
    }
}

/// Permanently redacts all characters/glyphs in `layer` whose bounding box intersects
/// any [`RedactionRect`] targeting `layer.page`.
///
/// Partially overlapping spans are split cleanly into surviving left/right/middle
/// sub-spans with recomputed bounding boxes, while every redacted character is
/// physically deleted from the document model. Any metadata entry containing a
/// non-empty removed fragment (or explicitly listed in `metadata_keys_to_scrub`)
/// is also scrubbed.
pub fn redact_page(
    layer: &PdfPageTextLayer,
    redactions: &[RedactionRect],
    metadata_keys_to_scrub: &[&str],
    timestamp_utc: impl Into<String>,
) -> RedactionReport {
    let pre_bytes = layer.canonical_bytes();
    let pre_fnv64 = fnv1a_64(&pre_bytes);
    let pre_sha256 = sha256_hex(&pre_bytes);

    let page_rects: Vec<PdfRect> = redactions
        .iter()
        .filter(|r| r.page == layer.page)
        .map(|r| r.rect)
        .collect();

    let mut surviving_spans: Vec<TextSpan> = Vec::with_capacity(layer.spans.len());
    let mut removed_fragments: Vec<String> = Vec::new();
    let mut stripped_span_count = 0usize;
    let mut split_span_count = 0usize;
    let mut stripped_char_count = 0usize;

    for span in &layer.spans {
        let span_intersects = page_rects.iter().any(|r| span.rect.intersects(r));
        if !span_intersects {
            surviving_spans.push(span.clone());
            continue;
        }

        let boxes = span.char_boxes();
        if boxes.is_empty() {
            stripped_span_count += 1;
            continue;
        }

        let has_explicit_bounds = span
            .glyph_x_bounds
            .as_ref()
            .is_some_and(|b| b.len() == boxes.len());

        let mut keep_runs: Vec<Vec<(char, PdfRect)>> = Vec::new();
        let mut current_keep: Vec<(char, PdfRect)> = Vec::new();
        let mut current_removed = String::new();
        let mut removed_in_span = 0usize;

        for (ch, cbox) in boxes {
            let hit = page_rects.iter().any(|r| cbox.intersects(r));
            if hit {
                removed_in_span += 1;
                stripped_char_count += 1;
                current_removed.push(ch);
                if !current_keep.is_empty() {
                    keep_runs.push(std::mem::take(&mut current_keep));
                }
            } else {
                if !current_removed.is_empty() {
                    removed_fragments.push(std::mem::take(&mut current_removed));
                }
                current_keep.push((ch, cbox));
            }
        }
        if !current_keep.is_empty() {
            keep_runs.push(current_keep);
        }
        if !current_removed.is_empty() {
            removed_fragments.push(current_removed);
        }

        if removed_in_span == 0 {
            surviving_spans.push(span.clone());
        } else if keep_runs.is_empty() {
            stripped_span_count += 1;
        } else {
            split_span_count += 1;
            for run in keep_runs {
                let text: String = run.iter().map(|(ch, _)| *ch).collect();
                let x0 = run
                    .iter()
                    .map(|(_, b)| b.x0)
                    .fold(f32::INFINITY, f32::min);
                let x1 = run
                    .iter()
                    .map(|(_, b)| b.x1)
                    .fold(f32::NEG_INFINITY, f32::max);
                let rect = PdfRect::new(x0, span.rect.y0, x1, span.rect.y1);
                let glyph_x_bounds = if has_explicit_bounds {
                    Some(run.iter().map(|(_, b)| (b.x0, b.x1)).collect())
                } else {
                    None
                };
                surviving_spans.push(TextSpan {
                    text,
                    rect,
                    glyph_x_bounds,
                });
            }
        }
    }

    // Scrub metadata: remove explicitly requested keys and any entry containing a
    // non-whitespace redacted fragment (length >= 2 to avoid nuking metadata on a single space).
    let mut cleaned_metadata = BTreeMap::new();
    let mut scrubbed_metadata_keys = 0usize;
    let significant_fragments: Vec<&str> = removed_fragments
        .iter()
        .map(|s| s.trim())
        .filter(|s| s.chars().count() >= 2)
        .collect();

    for (key, value) in &layer.metadata {
        let explicit_scrub = metadata_keys_to_scrub.iter().any(|k| *k == key);
        let contains_redacted = significant_fragments
            .iter()
            .any(|frag| key.contains(frag) || value.contains(frag));
        if explicit_scrub || contains_redacted {
            scrubbed_metadata_keys += 1;
        } else {
            cleaned_metadata.insert(key.clone(), value.clone());
        }
    }

    let redacted_layer = PdfPageTextLayer {
        page: layer.page,
        spans: surviving_spans,
        metadata: cleaned_metadata,
    };

    let post_bytes = redacted_layer.canonical_bytes();
    let post_fnv64 = fnv1a_64(&post_bytes);
    let post_sha256 = sha256_hex(&post_bytes);

    let mut certificate = RedactionCertificate {
        page: layer.page,
        pre_redaction_fnv64: pre_fnv64,
        post_redaction_fnv64: post_fnv64,
        pre_redaction_sha256: pre_sha256,
        post_redaction_sha256: post_sha256,
        redacted_rect_count: page_rects.len(),
        stripped_span_count,
        split_span_count,
        stripped_char_count,
        scrubbed_metadata_keys,
        timestamp_utc: timestamp_utc.into(),
        certificate_sha256: String::new(),
    };
    certificate.certificate_sha256 = certificate.compute_seal();

    RedactionReport {
        redacted_layer,
        removed_fragments,
        certificate,
    }
}

/// Verifies zero residue on a redacted page:
/// 1. No forbidden substring exists in any surviving [`TextSpan`].
/// 2. No forbidden substring can be reconstructed by concatenating adjacent spans.
/// 3. No forbidden substring remains in any metadata key or value.
/// 4. No surviving glyph bounding box intersects any applied [`RedactionRect`] for this page.
pub fn verify_zero_residue(
    layer: &PdfPageTextLayer,
    forbidden_substrings: &[&str],
    applied_redactions: &[RedactionRect],
) -> Result<(), Vec<ResidueLeak>> {
    let mut leaks = Vec::new();

    for &needle in forbidden_substrings {
        if needle.is_empty() {
            continue;
        }
        let mut found_in_single_span = false;
        for (idx, span) in layer.spans.iter().enumerate() {
            if span.text.contains(needle) {
                found_in_single_span = true;
                leaks.push(ResidueLeak::SpanText {
                    span_index: idx,
                    forbidden: needle.to_string(),
                });
            }
        }
        if !found_in_single_span && layer.plain_text().contains(needle) {
            leaks.push(ResidueLeak::CrossSpanText {
                forbidden: needle.to_string(),
            });
        }
        for (k, v) in &layer.metadata {
            if k.contains(needle) {
                leaks.push(ResidueLeak::MetadataKey {
                    key: k.clone(),
                    forbidden: needle.to_string(),
                });
            }
            if v.contains(needle) {
                leaks.push(ResidueLeak::MetadataValue {
                    key: k.clone(),
                    forbidden: needle.to_string(),
                });
            }
        }
    }

    let page_rects: Vec<PdfRect> = applied_redactions
        .iter()
        .filter(|r| r.page == layer.page)
        .map(|r| r.rect)
        .collect();

    for (span_idx, span) in layer.spans.iter().enumerate() {
        for (char_idx, (ch, cbox)) in span.char_boxes().into_iter().enumerate() {
            if page_rects.iter().any(|r| cbox.intersects(r)) {
                leaks.push(ResidueLeak::IntersectingGlyph {
                    span_index: span_idx,
                    char_index: char_idx,
                    glyph: ch,
                });
            }
        }
    }

    if leaks.is_empty() {
        Ok(())
    } else {
        Err(leaks)
    }
}

/// 64-bit FNV-1a hash (fast deterministic content fingerprint).
pub fn fnv1a_64(data: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x00000100000001b3;
    let mut hash = OFFSET_BASIS;
    for &byte in data {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// Pure-Rust FIPS 180-4 SHA-256 digest.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(((data.len() + 9 + 63) / 64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Returns the lowercase 64-character hexadecimal SHA-256 digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = sha256(data);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn full_and_partial_span_redaction_physically_deletes_characters() {
        let mut page = PdfPageTextLayer::new(0);
        // Span 0: completely inside redaction rect -> physically stripped.
        page.add_span(TextSpan::new(
            "TOP SECRET",
            PdfRect::new(50.0, 20.0, 150.0, 34.0),
        ));
        // Span 1: 27 chars at 10pt each across x = 0..270.
        // "SSN: 123-45-6789 (verified)"
        // Indices 0..5 = "SSN: " (0..50)
        // Indices 5..16 = "123-45-6789" (50..160)
        // Indices 16..27 = " (verified)" (160..270)
        page.add_span(TextSpan::new(
            "SSN: 123-45-6789 (verified)",
            PdfRect::new(0.0, 60.0, 270.0, 74.0),
        ));
        // Span 2: untouched line below.
        page.add_span(TextSpan::new(
            "Public summary line.",
            PdfRect::new(0.0, 100.0, 200.0, 114.0),
        ));
        // Metadata containing redacted secret + safe title.
        page.set_metadata("Subject", "Account SSN 123-45-6789");
        page.set_metadata("Title", "Quarterly Report");

        let redactions = vec![
            RedactionRect::new(0, PdfRect::new(40.0, 15.0, 160.0, 40.0), Some("Classified".into())),
            RedactionRect::new(0, PdfRect::new(50.0, 58.0, 160.0, 76.0), Some("SSN".into())),
            // Redaction on another page must not affect page 0.
            RedactionRect::new(1, PdfRect::new(0.0, 0.0, 500.0, 500.0), Some("OtherPage".into())),
        ];

        let report = redact_page(&page, &redactions, &[], "2026-12-02T20:30:00Z");

        // Span 0 completely removed; Span 1 split into two clean surviving spans; Span 2 intact.
        assert_eq!(report.redacted_layer.spans.len(), 3);
        assert_eq!(report.redacted_layer.spans[0].text, "SSN: ");
        assert_eq!(
            report.redacted_layer.spans[0].rect,
            PdfRect::new(0.0, 60.0, 50.0, 74.0)
        );
        assert_eq!(report.redacted_layer.spans[1].text, " (verified)");
        assert_eq!(
            report.redacted_layer.spans[1].rect,
            PdfRect::new(160.0, 60.0, 270.0, 74.0)
        );
        assert_eq!(report.redacted_layer.spans[2].text, "Public summary line.");

        // Metadata containing "123-45-6789" was scrubbed; safe "Title" survived.
        assert!(!report.redacted_layer.metadata.contains_key("Subject"));
        assert_eq!(
            report.redacted_layer.metadata.get("Title").map(String::as_str),
            Some("Quarterly Report")
        );

        // Zero-residue verification passes for both deleted secrets and applied rects.
        assert!(verify_zero_residue(
            &report.redacted_layer,
            &["TOP SECRET", "123-45-6789"],
            &redactions
        )
        .is_ok());

        // Certificate reflects exact counts and hash transitions.
        let cert = &report.certificate;
        assert_eq!(cert.redacted_rect_count, 2);
        assert_eq!(cert.stripped_span_count, 1);
        assert_eq!(cert.split_span_count, 1);
        assert_eq!(cert.stripped_char_count, "TOP SECRET".len() + "123-45-6789".len());
        assert_eq!(cert.scrubbed_metadata_keys, 1);
        assert_ne!(cert.pre_redaction_fnv64, cert.post_redaction_fnv64);
        assert_ne!(cert.pre_redaction_sha256, cert.post_redaction_sha256);
        assert!(cert.verify_integrity());
    }

    #[test]
    fn explicit_glyph_bounds_and_multiple_cuts_in_one_span() {
        // "ABCDEF" with non-uniform explicit glyph widths.
        let span = TextSpan::with_glyph_bounds(
            "ABCDEF",
            PdfRect::new(0.0, 10.0, 70.0, 24.0),
            vec![
                (0.0, 10.0),  // A
                (10.0, 25.0), // B
                (25.0, 35.0), // C
                (35.0, 50.0), // D
                (50.0, 60.0), // E
                (60.0, 70.0), // F
            ],
        );
        let page = PdfPageTextLayer::with_spans(0, vec![span]);
        let redactions = vec![
            RedactionRect::new(0, PdfRect::new(11.0, 10.0, 24.0, 24.0), None), // hits B
            RedactionRect::new(0, PdfRect::new(49.0, 10.0, 61.0, 24.0), None), // hits D, E, F edges
        ];

        let report = redact_page(&page, &redactions, &[], "2026-12-02T20:31:00Z");
        let texts: Vec<&str> = report
            .redacted_layer
            .spans
            .iter()
            .map(|s| s.text.as_str())
            .collect();
        assert_eq!(texts, vec!["A", "C"]);
        assert_eq!(
            report.redacted_layer.spans[0].glyph_x_bounds,
            Some(vec![(0.0, 10.0)])
        );
        assert_eq!(
            report.redacted_layer.spans[1].glyph_x_bounds,
            Some(vec![(25.0, 35.0)])
        );
        assert!(verify_zero_residue(&report.redacted_layer, &["B", "D", "E", "F"], &redactions).is_ok());
    }

    #[test]
    fn zero_residue_verification_detects_text_cross_span_metadata_and_geometry_leaks() {
        let mut page = PdfPageTextLayer::new(0);
        page.add_span(TextSpan::new("SEC", PdfRect::new(0.0, 0.0, 30.0, 12.0)));
        page.add_span(TextSpan::new("RET", PdfRect::new(30.0, 0.0, 60.0, 12.0)));
        page.set_metadata("Author", "Contains SECRET inside metadata");

        let rects = vec![RedactionRect::new(0, PdfRect::new(5.0, 0.0, 15.0, 12.0), None)];
        let leaks = verify_zero_residue(&page, &["SECRET"], &rects).unwrap_err();

        assert!(leaks.iter().any(|l| matches!(l, ResidueLeak::CrossSpanText { .. })));
        assert!(leaks.iter().any(|l| matches!(l, ResidueLeak::MetadataValue { .. })));
        assert!(leaks.iter().any(|l| matches!(l, ResidueLeak::IntersectingGlyph { .. })));
    }

    #[test]
    fn certificate_detects_tampering() {
        let mut page = PdfPageTextLayer::new(0);
        page.add_span(TextSpan::new("Confidential", PdfRect::new(10.0, 10.0, 130.0, 24.0)));
        let redactions = vec![RedactionRect::new(
            0,
            PdfRect::new(0.0, 0.0, 140.0, 30.0),
            Some("NDA".into()),
        )];

        let mut report = redact_page(&page, &redactions, &[], "2026-12-02T20:32:00Z");
        assert!(report.certificate.verify_integrity());

        // Tampering with any field invalidates the SHA-256 certificate seal.
        report.certificate.stripped_char_count = 0;
        assert!(!report.certificate.verify_integrity());
    }
}
