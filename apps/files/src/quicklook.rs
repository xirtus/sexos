// SPDX-License-Identifier: GPL-3.0-only
//! Loom Quick Look: instant side-pane file preview synthesis.
//!
//! Synthesizes lightweight previews from a bounded prefix of a file so multi-gigabyte
//! images or archives never stall the UI:
//! - UTF-8 text & source code snippets with line numbers and language detection
//! - Markdown heading outline extraction
//! - Image dimension header inspection (PNG, JPEG, BMP, PPM/PGM/PBM)
//! - Binary magic signature detection and bounded hex/ASCII header summary
//!
//! Pure `no_std` + `alloc` module; host-tested via `rustc --edition 2021 --test`.

#![cfg_attr(not(test), allow(dead_code))]

#[cfg(test)]
extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Maximum bytes read from disk for a Quick Look preview (16 KiB).
pub const MAX_PREVIEW_BYTES: usize = 16 * 1024;
/// Maximum source/text lines included in a snippet preview.
pub const MAX_SNIPPET_LINES: usize = 24;
/// Maximum display characters per snippet line before ellipsis truncation.
pub const MAX_LINE_CHARS: usize = 96;
/// Maximum Markdown headings captured for the outline.
pub const MAX_OUTLINE_HEADINGS: usize = 16;
/// Maximum bytes formatted in a binary hex header dump (8 rows x 16 bytes).
pub const MAX_HEX_BYTES: usize = 128;

/// Image metadata parsed directly from container headers without full decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageMeta {
    pub format: &'static str,
    pub width: u32,
    pub height: u32,
    pub detail: &'static str,
}

/// High-level preview category synthesized for a file or folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewKind {
    Directory,
    Empty,
    Image(ImageMeta),
    Markdown {
        outline: Vec<(usize, String)>,
        snippet: Vec<String>,
        truncated: bool,
    },
    Text {
        language: &'static str,
        line_count: usize,
        snippet: Vec<String>,
        truncated: bool,
    },
    Binary {
        magic: &'static str,
        hex_lines: Vec<String>,
        truncated: bool,
    },
}

/// Complete Quick Look preview payload ready for side-pane rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickLookPreview {
    pub name: String,
    pub total_size: u64,
    pub inspected_bytes: usize,
    pub kind: PreviewKind,
}

/// UI state for the Loom Quick Look side-pane.
#[derive(Clone, Debug, Default)]
pub struct QuickLookState {
    pub open: bool,
    pub cached_path: Option<Vec<u8>>,
    pub preview: Option<QuickLookPreview>,
}

impl QuickLookState {
    pub const fn new() -> Self {
        Self {
            open: false,
            cached_path: None,
            preview: None,
        }
    }

    pub fn toggle(&mut self) -> bool {
        self.open = !self.open;
        if !self.open {
            self.cached_path = None;
            self.preview = None;
        }
        self.open
    }

    pub fn close(&mut self) {
        self.open = false;
        self.cached_path = None;
        self.preview = None;
    }

    pub fn invalidate(&mut self) {
        self.cached_path = None;
        self.preview = None;
    }

    pub fn matches_path(&self, path: &[u8]) -> bool {
        self.cached_path.as_deref() == Some(path)
    }

    pub fn set(&mut self, path: Vec<u8>, preview: QuickLookPreview) {
        self.cached_path = Some(path);
        self.preview = Some(preview);
    }
}

/// Detects a display language name from a filename's extension or basename.
pub fn detect_language(name: &[u8]) -> &'static str {
    let base = name.rsplit(|b| *b == b'/').next().unwrap_or(name);
    if base.eq_ignore_ascii_case(b"makefile") || base.eq_ignore_ascii_case(b"gnumakefile") {
        return "Makefile";
    }
    if base.eq_ignore_ascii_case(b"dockerfile") {
        return "Dockerfile";
    }
    let Some(dot) = base.iter().rposition(|b| *b == b'.') else {
        return "Plain Text";
    };
    let ext = &base[dot + 1..];
    let mut lower = [0u8; 12];
    if ext.is_empty() || ext.len() > lower.len() {
        return "Plain Text";
    }
    for (dst, src) in lower.iter_mut().zip(ext) {
        *dst = src.to_ascii_lowercase();
    }
    match &lower[..ext.len()] {
        b"rs" => "Rust",
        b"c" | b"h" => "C",
        b"cc" | b"cpp" | b"cxx" | b"hpp" | b"hh" => "C++",
        b"py" | b"pyi" => "Python",
        b"js" | b"mjs" | b"cjs" => "JavaScript",
        b"ts" | b"tsx" => "TypeScript",
        b"jsx" => "JSX",
        b"md" | b"markdown" => "Markdown",
        b"toml" => "TOML",
        b"json" | b"jsonl" => "JSON",
        b"yaml" | b"yml" => "YAML",
        b"sh" | b"bash" | b"zsh" | b"qlue" => "Shell",
        b"html" | b"htm" => "HTML",
        b"css" | b"scss" => "CSS",
        b"xml" | b"svg" => "XML",
        b"sql" => "SQL",
        b"s" | b"asm" => "Assembly",
        b"go" => "Go",
        b"zig" => "Zig",
        b"lua" => "Lua",
        b"ini" | b"conf" | b"cfg" => "Config",
        b"csv" | b"tsv" => "CSV",
        b"log" => "Log",
        _ => "Plain Text",
    }
}

/// Inspects image dimensions directly from PNG, JPEG, BMP, or PPM/PGM/PBM headers.
pub fn inspect_image_header(bytes: &[u8]) -> Option<ImageMeta> {
    parse_png_header(bytes)
        .or_else(|| parse_jpeg_header(bytes))
        .or_else(|| parse_bmp_header(bytes))
        .or_else(|| parse_pnm_header(bytes))
}

fn parse_png_header(b: &[u8]) -> Option<ImageMeta> {
    if b.len() < 26 || &b[0..8] != b"\x89PNG\r\n\x1a\n" || &b[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([b[16], b[17], b[18], b[19]]);
    let height = u32::from_be_bytes([b[20], b[21], b[22], b[23]]);
    let detail = match b[25] {
        0 => "Grayscale",
        2 => "RGB",
        3 => "Indexed",
        4 => "Grayscale+Alpha",
        6 => "RGBA",
        _ => "PNG",
    };
    Some(ImageMeta {
        format: "PNG",
        width,
        height,
        detail,
    })
}

fn parse_jpeg_header(b: &[u8]) -> Option<ImageMeta> {
    if b.len() < 4 || b[0] != 0xFF || b[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 3 < b.len() {
        while i < b.len() && b[i] != 0xFF {
            i += 1;
        }
        while i < b.len() && b[i] == 0xFF {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let marker = b[i];
        i += 1;
        // Standalone markers with no payload length.
        if matches!(marker, 0x01 | 0xD0..=0xD9) {
            if marker == 0xD9 {
                break;
            }
            continue;
        }
        if i + 2 > b.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([b[i], b[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > b.len() {
            break;
        }
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof && seg_len >= 7 {
            let height = u16::from_be_bytes([b[i + 3], b[i + 4]]) as u32;
            let width = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
            let detail = if marker == 0xC2 {
                "Progressive"
            } else {
                "Baseline"
            };
            return Some(ImageMeta {
                format: "JPEG",
                width,
                height,
                detail,
            });
        }
        i += seg_len;
    }
    None
}

fn parse_bmp_header(b: &[u8]) -> Option<ImageMeta> {
    if b.len() < 30 || &b[0..2] != b"BM" {
        return None;
    }
    let dib_size = u32::from_le_bytes([b[14], b[15], b[16], b[17]]);
    if dib_size < 12 {
        return None;
    }
    let (width, height, bpp) = if dib_size == 12 {
        let w = u16::from_le_bytes([b[18], b[19]]) as u32;
        let h = u16::from_le_bytes([b[20], b[21]]) as u32;
        let bits = u16::from_le_bytes([b[24], b[25]]);
        (w, h, bits)
    } else {
        let w = i32::from_le_bytes([b[18], b[19], b[20], b[21]]).unsigned_abs();
        let h = i32::from_le_bytes([b[22], b[23], b[24], b[25]]).unsigned_abs();
        let bits = u16::from_le_bytes([b[28], b[29]]);
        (w, h, bits)
    };
    let detail = match bpp {
        32 => "32-bit BGRA",
        24 => "24-bit BGR",
        16 => "16-bit",
        8 => "8-bit Indexed",
        1 => "1-bit Mono",
        _ => "Bitmap",
    };
    Some(ImageMeta {
        format: "BMP",
        width,
        height,
        detail,
    })
}

fn parse_pnm_header(b: &[u8]) -> Option<ImageMeta> {
    if b.len() < 7 || b[0] != b'P' || !(b'1'..=b'6').contains(&b[1]) {
        return None;
    }
    if !b[2].is_ascii_whitespace() && b[2] != b'#' {
        return None;
    }
    let (format, detail) = match b[1] {
        b'1' => ("PBM", "ASCII Bitmap"),
        b'2' => ("PGM", "ASCII Graymap"),
        b'3' => ("PPM", "ASCII Pixmap"),
        b'4' => ("PBM", "Raw Bitmap"),
        b'5' => ("PGM", "Raw Graymap"),
        b'6' => ("PPM", "Raw Pixmap"),
        _ => return None,
    };
    let mut i = 2usize;
    let mut nums = [0u32; 2];
    let mut got = 0usize;
    while i < b.len() && got < 2 {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < b.len() && b[i] == b'#' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return None;
        }
        let val = core::str::from_utf8(&b[start..i]).ok()?.parse::<u32>().ok()?;
        nums[got] = val;
        got += 1;
    }
    if got < 2 || nums[0] == 0 || nums[1] == 0 {
        return None;
    }
    Some(ImageMeta {
        format,
        width: nums[0],
        height: nums[1],
        detail,
    })
}

/// Detects common binary container or executable magic signatures.
pub fn detect_magic(b: &[u8]) -> &'static str {
    if b.starts_with(b"\x7FELF") {
        return "ELF Executable / Object";
    }
    if b.starts_with(b"\xCF\xFA\xED\xFE") || b.starts_with(b"\xFE\xED\xFA\xCF") {
        return "Mach-O 64-bit Binary";
    }
    if b.starts_with(b"MZ") {
        return "PE/COFF Executable";
    }
    if b.starts_with(b"%PDF-") {
        return "PDF Document";
    }
    if b.starts_with(b"PK\x03\x04") || b.starts_with(b"PK\x05\x06") {
        return "ZIP Archive";
    }
    if b.starts_with(b"\x1F\x8B") {
        return "GZIP Compressed Data";
    }
    if b.starts_with(b"\x28\xB5\x2F\xFD") {
        return "Zstandard Archive";
    }
    if b.starts_with(b"\xFD7zXZ\x00") {
        return "XZ Compressed Data";
    }
    if b.starts_with(b"\x00asm") {
        return "WebAssembly Module";
    }
    if b.starts_with(b"SQLite format 3\0") {
        return "SQLite 3 Database";
    }
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        return "GIF Image";
    }
    if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        return "WebP Image";
    }
    if b.starts_with(b"fLaC") {
        return "FLAC Audio";
    }
    if b.starts_with(b"OggS") {
        return "Ogg Container";
    }
    if b.starts_with(b"ID3") {
        return "MP3 Audio (ID3)";
    }
    "Binary Data"
}

/// Extracts ATX headings (`#` .. `######`) from Markdown text, skipping fenced code blocks.
pub fn extract_markdown_outline(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let level = trimmed.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&level) && trimmed.as_bytes().get(level) == Some(&b' ') {
            let title = trimmed[level + 1..].trim().trim_end_matches('#').trim();
            if !title.is_empty() {
                out.push((level, truncate_chars(title, MAX_LINE_CHARS)));
                if out.len() >= MAX_OUTLINE_HEADINGS {
                    break;
                }
            }
        }
    }
    out
}

/// Formats up to `max_bytes` of binary data into canonical `OFFSET  HEX  |ASCII|` rows.
pub fn format_hex_dump(bytes: &[u8], max_bytes: usize) -> Vec<String> {
    let cap = bytes.len().min(max_bytes);
    let mut lines = Vec::new();
    let mut offset = 0usize;
    while offset < cap {
        let chunk = &bytes[offset..(offset + 16).min(cap)];
        let mut row = format!("{:04x}  ", offset);
        for i in 0..16 {
            if i < chunk.len() {
                row.push_str(&format!("{:02x} ", chunk[i]));
            } else {
                row.push_str("   ");
            }
            if i == 7 {
                row.push(' ');
            }
        }
        row.push_str(" |");
        for &b in chunk {
            let ch = if (0x20..=0x7E).contains(&b) {
                b as char
            } else {
                '.'
            };
            row.push(ch);
        }
        row.push('|');
        lines.push(row);
        offset += 16;
    }
    lines
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    for ch in s.chars() {
        if count >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

fn format_numbered_snippet(text: &str) -> (Vec<String>, usize, bool) {
    let mut lines = Vec::new();
    let mut total_lines = 0usize;
    let mut truncated = false;
    for line in text.lines() {
        total_lines += 1;
        if lines.len() < MAX_SNIPPET_LINES {
            let clean = line.trim_end_matches('\r');
            lines.push(format!(
                "{:>3} | {}",
                total_lines,
                truncate_chars(clean, MAX_LINE_CHARS)
            ));
        } else {
            truncated = true;
        }
    }
    (lines, total_lines, truncated)
}

fn utf8_prefix(bytes: &[u8]) -> Option<&str> {
    if bytes.iter().take(4096).any(|&b| b == 0) {
        return None;
    }
    match core::str::from_utf8(bytes) {
        Ok(s) => Some(s),
        Err(e) => {
            // Allow an incomplete trailing UTF-8 sequence caused by our byte cap.
            let valid = e.valid_up_to();
            if valid > 0 && bytes.len().saturating_sub(valid) < 4 {
                core::str::from_utf8(&bytes[..valid]).ok()
            } else {
                None
            }
        }
    }
}

/// Synthesizes a Quick Look preview from a bounded file prefix (`head_bytes`).
pub fn synthesize(name: &[u8], total_size: u64, head_bytes: &[u8], is_dir: bool) -> QuickLookPreview {
    let display_name = core::str::from_utf8(name).unwrap_or("?");
    let capped = &head_bytes[..head_bytes.len().min(MAX_PREVIEW_BYTES)];
    let size_capped = total_size > capped.len() as u64;

    if is_dir {
        return QuickLookPreview {
            name: String::from(display_name),
            total_size,
            inspected_bytes: 0,
            kind: PreviewKind::Directory,
        };
    }

    if total_size == 0 && capped.is_empty() {
        return QuickLookPreview {
            name: String::from(display_name),
            total_size: 0,
            inspected_bytes: 0,
            kind: PreviewKind::Empty,
        };
    }

    if let Some(meta) = inspect_image_header(capped) {
        return QuickLookPreview {
            name: String::from(display_name),
            total_size,
            inspected_bytes: capped.len(),
            kind: PreviewKind::Image(meta),
        };
    }

    if let Some(text) = utf8_prefix(capped) {
        let language = detect_language(name);
        let (snippet, line_count, line_truncated) = format_numbered_snippet(text);
        let truncated = size_capped || line_truncated;
        if language == "Markdown" {
            let outline = extract_markdown_outline(text);
            return QuickLookPreview {
                name: String::from(display_name),
                total_size,
                inspected_bytes: capped.len(),
                kind: PreviewKind::Markdown {
                    outline,
                    snippet,
                    truncated,
                },
            };
        }
        return QuickLookPreview {
            name: String::from(display_name),
            total_size,
            inspected_bytes: capped.len(),
            kind: PreviewKind::Text {
                language,
                line_count,
                snippet,
                truncated,
            },
        };
    }

    let magic = detect_magic(capped);
    let hex_lines = format_hex_dump(capped, MAX_HEX_BYTES);
    let truncated = size_capped || capped.len() > MAX_HEX_BYTES;
    QuickLookPreview {
        name: String::from(display_name),
        total_size,
        inspected_bytes: capped.len(),
        kind: PreviewKind::Binary {
            magic,
            hex_lines,
            truncated,
        },
    }
}

impl QuickLookPreview {
    /// Renders a clean text representation of the Quick Look side-pane.
    pub fn render_pane(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "--- Quick Look: {} ({} bytes) ---\n",
            self.name, self.total_size
        ));
        match &self.kind {
            PreviewKind::Directory => {
                out.push_str("  [Folder] Press Enter to open.\n");
            }
            PreviewKind::Empty => {
                out.push_str("  (empty file)\n");
            }
            PreviewKind::Image(meta) => {
                out.push_str(&format!(
                    "  Image: {}  {}x{} px  ({})\n",
                    meta.format, meta.width, meta.height, meta.detail
                ));
            }
            PreviewKind::Markdown {
                outline,
                snippet,
                truncated,
            } => {
                if !outline.is_empty() {
                    out.push_str("  Outline:\n");
                    for (level, title) in outline {
                        for _ in 0..*level {
                            out.push_str("  ");
                        }
                        out.push_str(&format!("- {}\n", title));
                    }
                    out.push('\n');
                }
                for line in snippet {
                    out.push_str("  ");
                    out.push_str(line);
                    out.push('\n');
                }
                if *truncated {
                    out.push_str("  ... (preview capped)\n");
                }
            }
            PreviewKind::Text {
                language,
                line_count,
                snippet,
                truncated,
            } => {
                out.push_str(&format!(
                    "  Language: {}  ({} lines inspected)\n",
                    language, line_count
                ));
                for line in snippet {
                    out.push_str("  ");
                    out.push_str(line);
                    out.push('\n');
                }
                if *truncated {
                    out.push_str("  ... (preview capped)\n");
                }
            }
            PreviewKind::Binary {
                magic,
                hex_lines,
                truncated,
            } => {
                out.push_str(&format!("  Type: {}\n", magic));
                for line in hex_lines {
                    out.push_str("  ");
                    out.push_str(line);
                    out.push('\n');
                }
                if *truncated {
                    out.push_str("  ... (binary header capped)\n");
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_languages() {
        assert_eq!(detect_language(b"loom.rs"), "Rust");
        assert_eq!(detect_language(b"README.md"), "Markdown");
        assert_eq!(detect_language(b"Cargo.toml"), "TOML");
        assert_eq!(detect_language(b"Makefile"), "Makefile");
        assert_eq!(detect_language(b"script.qlue"), "Shell");
        assert_eq!(detect_language(b"unknown"), "Plain Text");
    }

    #[test]
    fn inspects_png_jpeg_bmp_and_ppm_headers() {
        // PNG 640x480 RGBA
        let mut png = [0u8; 32];
        png[0..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&640u32.to_be_bytes());
        png[20..24].copy_from_slice(&480u32.to_be_bytes());
        png[24] = 8;
        png[25] = 6;
        let meta = inspect_image_header(&png).expect("png header");
        assert_eq!(
            meta,
            ImageMeta {
                format: "PNG",
                width: 640,
                height: 480,
                detail: "RGBA"
            }
        );

        // JPEG 1920x1080 SOF0
        let jpeg: &[u8] = &[
            0xFF, 0xD8, // SOI
            0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, // APP0
            0xFF, 0xC0, 0x00, 0x0B, 0x08, // SOF0, len 11, precision 8
            0x04, 0x38, // height = 1080
            0x07, 0x80, // width = 1920
            0x03, 0x01, 0x11, 0x00,
        ];
        let meta = inspect_image_header(jpeg).expect("jpeg header");
        assert_eq!(meta.format, "JPEG");
        assert_eq!((meta.width, meta.height), (1920, 1080));
        assert_eq!(meta.detail, "Baseline");

        // BMP 320x240 24-bit
        let mut bmp = [0u8; 34];
        bmp[0..2].copy_from_slice(b"BM");
        bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
        bmp[18..22].copy_from_slice(&320i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&(-240i32).to_le_bytes());
        bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
        let meta = inspect_image_header(&bmp).expect("bmp header");
        assert_eq!(meta.format, "BMP");
        assert_eq!((meta.width, meta.height), (320, 240));
        assert_eq!(meta.detail, "24-bit BGR");

        // PPM P6 with comment
        let ppm = b"P6\n# generated by loom\n800 600\n255\n\x00\x01\x02";
        let meta = inspect_image_header(ppm).expect("ppm header");
        assert_eq!(meta.format, "PPM");
        assert_eq!((meta.width, meta.height), (800, 600));
        assert_eq!(meta.detail, "Raw Pixmap");
    }

    #[test]
    fn synthesizes_markdown_outline_and_skips_code_fences() {
        let md = b"# Loom Guide\n\nIntro\n\n```sh\n# not a heading\n```\n\n## Quick Look\n### Images\n";
        let p = synthesize(b"guide.md", md.len() as u64, md, false);
        match &p.kind {
            PreviewKind::Markdown { outline, snippet, truncated } => {
                assert_eq!(
                    outline,
                    &alloc::vec![
                        (1, String::from("Loom Guide")),
                        (2, String::from("Quick Look")),
                        (3, String::from("Images")),
                    ]
                );
                assert!(!truncated);
                assert!(snippet[0].contains("1 | # Loom Guide"));
            }
            other => panic!("expected Markdown preview, got {:?}", other),
        }
        let rendered = p.render_pane();
        assert!(rendered.contains("Outline:"));
        assert!(rendered.contains("- Quick Look"));
    }

    #[test]
    fn synthesizes_text_with_line_numbers_and_strict_size_cap() {
        let mut huge = Vec::new();
        for i in 1..=60 {
            huge.extend_from_slice(format!("let line_{} = {};\n", i, i).as_bytes());
        }
        let fake_total_size = 500 * 1024 * 1024; // 500 MiB file on disk
        let p = synthesize(b"main.rs", fake_total_size, &huge, false);
        match &p.kind {
            PreviewKind::Text {
                language,
                snippet,
                truncated,
                ..
            } => {
                assert_eq!(*language, "Rust");
                assert_eq!(snippet.len(), MAX_SNIPPET_LINES);
                assert!(snippet[0].contains("1 | let line_1 = 1;"));
                assert!(*truncated);
            }
            other => panic!("expected Text preview, got {:?}", other),
        }
    }

    #[test]
    fn synthesizes_binary_magic_and_bounded_hex_dump() {
        let mut elf = alloc::vec![0u8; 512];
        elf[0..4].copy_from_slice(b"\x7FELF");
        elf[4] = 2;
        let p = synthesize(b"spindle", 2_000_000, &elf, false);
        match &p.kind {
            PreviewKind::Binary {
                magic,
                hex_lines,
                truncated,
            } => {
                assert_eq!(*magic, "ELF Executable / Object");
                assert_eq!(hex_lines.len(), MAX_HEX_BYTES / 16);
                assert!(hex_lines[0].starts_with("0000  7f 45 4c 46"));
                assert!(*truncated);
            }
            other => panic!("expected Binary preview, got {:?}", other),
        }
    }

    #[test]
    fn quicklook_state_toggle_and_cache() {
        let mut st = QuickLookState::new();
        assert!(!st.open);
        assert!(st.toggle());
        let p = synthesize(b"empty.txt", 0, b"", false);
        assert_eq!(p.kind, PreviewKind::Empty);
        st.set(b"/empty.txt".to_vec(), p);
        assert!(st.matches_path(b"/empty.txt"));
        assert!(!st.toggle());
        assert!(!st.matches_path(b"/empty.txt"));
    }
}
