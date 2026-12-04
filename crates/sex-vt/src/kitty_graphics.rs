// SPDX-License-Identifier: GPL-3.0-only
//! Kitty Graphics Protocol (APC `ESC_G...ESC\`) parser/placement store and
//! Kitty Keyboard Protocol (`CSI u`) disambiguated key encoder & flags stack.
//!
//! Designed for `#![no_std]` + `alloc` with zero-panic handling of malformed
//! escape sequences, chunked multi-APC base64 reassembly (`m=1`/`m=0`), and
//! bounded LRU image-memory eviction.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Default image-memory cap (64 MiB).
pub const DEFAULT_MEMORY_CAP: usize = 64 * 1024 * 1024;
/// Maximum size of a single decoded/inflated image payload.
const MAX_SINGLE_IMAGE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum Kitty keyboard protocol flags stack depth.
pub const MAX_KEYBOARD_STACK_DEPTH: usize = 64;

// ============================================================================
// Kitty Graphics Protocol
// ============================================================================

/// Pixel/container format carried by a Kitty Graphics command (`f=`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KittyFormat {
    /// 24-bit RGB (`f=24`).
    Rgb24,
    /// 32-bit RGBA (`f=32`, protocol default).
    Rgba32,
    /// PNG container (`f=100`).
    Png,
}

impl KittyFormat {
    /// Parses the numeric `f=` parameter.
    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            24 => Some(Self::Rgb24),
            32 => Some(Self::Rgba32),
            100 => Some(Self::Png),
            _ => None,
        }
    }

    /// Bytes per pixel for raw pixel formats (`None` for PNG).
    pub fn bytes_per_pixel(self) -> Option<usize> {
        match self {
            Self::Rgb24 => Some(3),
            Self::Rgba32 => Some(4),
            Self::Png => None,
        }
    }
}

/// Action requested by `a=`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KittyAction {
    /// `a=t` (default): transmit image data into the store.
    Transmit,
    /// `a=T`: transmit image data and immediately place it at the cursor.
    TransmitAndDisplay,
    /// `a=q`: query terminal support without storing the image.
    Query,
    /// `a=p`: place a previously transmitted image.
    Put,
    /// `a=d`: delete placements (and optionally image data).
    Delete,
}

/// Deletion selector for `a=d` (`d=` parameter).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KittyDeleteTarget {
    /// `d=a` / `d=A`: delete all visible placements (uppercase also frees image data).
    All { free_data: bool },
    /// `d=i` / `d=I`: delete by image ID (and optional placement ID).
    ById { id: u32, placement_id: Option<u32>, free_data: bool },
    /// `d=c` / `d=C`: delete placements intersecting the cursor cell.
    AtCursor { col: usize, row: usize, free_data: bool },
    /// `d=x` / `d=X`: delete placements intersecting a column.
    Column { col: usize, free_data: bool },
    /// `d=y` / `d=Y`: delete placements intersecting a row.
    Row { row: usize, free_data: bool },
    /// `d=z` / `d=Z`: delete placements matching a z-index.
    ZIndex { z: i32, free_data: bool },
}

/// Error returned when parsing or processing a malformed Kitty Graphics APC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KittyError {
    /// Missing `ESC_G` / `G` prefix or missing terminator.
    MalformedApc,
    /// Unsupported `f=` format code.
    UnsupportedFormat(u32),
    /// Unsupported `a=` action byte.
    UnsupportedAction(u8),
    /// Unsupported `t=` transmission medium (only direct `t=d` is accepted).
    UnsupportedMedium(u8),
    /// Invalid base64 payload.
    InvalidBase64,
    /// Failed zlib inflation for `o=z`.
    InvalidZlib,
    /// Raw pixel dimensions missing or do not match decoded payload length.
    InvalidDimensions,
    /// Payload exceeds the store's memory cap.
    MemoryLimitExceeded,
    /// Referenced image ID was not found in the store.
    ImageNotFound(u32),
}

/// Parsed Kitty Graphics APC command (`ESC_G<k=v,...>;<base64>ESC\`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KittyImageCmd {
    pub action: KittyAction,
    pub format: KittyFormat,
    pub image_id: u32,
    pub placement_id: u32,
    pub width: u32,
    pub height: u32,
    pub cols: u32,
    pub rows: u32,
    pub z_index: i32,
    pub quiet: u8,
    pub more_chunks: bool,
    pub delete_mode: Option<u8>,
    pub compressed: bool,
    pub payload_b64: Vec<u8>,
}

impl Default for KittyImageCmd {
    fn default() -> Self {
        Self {
            action: KittyAction::Transmit,
            format: KittyFormat::Rgba32,
            image_id: 0,
            placement_id: 0,
            width: 0,
            height: 0,
            cols: 0,
            rows: 0,
            z_index: 0,
            quiet: 0,
            more_chunks: false,
            delete_mode: None,
            compressed: false,
            payload_b64: Vec::new(),
        }
    }
}

/// Parses a Kitty Graphics APC sequence.
///
/// Accepts either full wire framing (`\x1b_G<k=v,...>;<base64>\x1b\\`) or an
/// already-unframed body starting with `G`. Never panics on malformed bytes.
pub fn parse_kitty_apc(raw: &[u8]) -> Result<KittyImageCmd, KittyError> {
    let body = if let Some(rest) = raw.strip_prefix(b"\x1b_") {
        rest.strip_suffix(b"\x1b\\").ok_or(KittyError::MalformedApc)?
    } else {
        raw
    };

    let body = body.strip_prefix(b"G").ok_or(KittyError::MalformedApc)?;
    let (control, payload) = match body.iter().position(|&b| b == b';') {
        Some(idx) => (&body[..idx], &body[idx + 1..]),
        None => (body, &[][..]),
    };

    let mut cmd = KittyImageCmd::default();
    if !control.is_empty() {
        for pair in control.split(|&b| b == b',') {
            if pair.is_empty() {
                continue;
            }
            let Some(eq) = pair.iter().position(|&b| b == b'=') else {
                return Err(KittyError::MalformedApc);
            };
            let key = &pair[..eq];
            let val = &pair[eq + 1..];
            if key.len() != 1 || val.is_empty() {
                return Err(KittyError::MalformedApc);
            }
            match key[0] {
                b'a' => {
                    cmd.action = match val[0] {
                        b't' => KittyAction::Transmit,
                        b'T' => KittyAction::TransmitAndDisplay,
                        b'q' => KittyAction::Query,
                        b'p' => KittyAction::Put,
                        b'd' => KittyAction::Delete,
                        other => return Err(KittyError::UnsupportedAction(other)),
                    };
                }
                b't' => {
                    if val[0] != b'd' {
                        return Err(KittyError::UnsupportedMedium(val[0]));
                    }
                }
                b'f' => {
                    let code = parse_u32(val).ok_or(KittyError::MalformedApc)?;
                    cmd.format =
                        KittyFormat::from_code(code).ok_or(KittyError::UnsupportedFormat(code))?;
                }
                b'o' => {
                    cmd.compressed = val[0] == b'z';
                }
                b'i' => cmd.image_id = parse_u32(val).ok_or(KittyError::MalformedApc)?,
                b'p' => cmd.placement_id = parse_u32(val).ok_or(KittyError::MalformedApc)?,
                b's' => cmd.width = parse_u32(val).ok_or(KittyError::MalformedApc)?,
                b'v' => cmd.height = parse_u32(val).ok_or(KittyError::MalformedApc)?,
                b'c' => cmd.cols = parse_u32(val).ok_or(KittyError::MalformedApc)?,
                b'r' => cmd.rows = parse_u32(val).ok_or(KittyError::MalformedApc)?,
                b'z' => cmd.z_index = parse_i32(val).ok_or(KittyError::MalformedApc)?,
                b'q' => {
                    let q = parse_u32(val).ok_or(KittyError::MalformedApc)?;
                    cmd.quiet = q.min(2) as u8;
                }
                b'm' => {
                    let m = parse_u32(val).ok_or(KittyError::MalformedApc)?;
                    cmd.more_chunks = m == 1;
                }
                b'd' => cmd.delete_mode = Some(val[0]),
                // Unknown/optional Kitty keys (x, y, w, h, X, Y, C, I, S, O) are safely ignored.
                _ => {}
            }
        }
    }

    cmd.payload_b64 = payload.to_vec();
    Ok(cmd)
}

fn parse_u32(bytes: &[u8]) -> Option<u32> {
    core::str::from_utf8(bytes).ok()?.parse::<u32>().ok()
}

fn parse_i32(bytes: &[u8]) -> Option<i32> {
    core::str::from_utf8(bytes).ok()?.parse::<i32>().ok()
}

/// Decodes standard base64 into `out`, ignoring ASCII whitespace. Never panics.
pub fn decode_base64(input: &[u8], out: &mut Vec<u8>) -> Result<(), KittyError> {
    let mut quad = [0u8; 4];
    let mut qlen = 0usize;
    let mut pad_seen = false;

    for &b in input {
        if b.is_ascii_whitespace() {
            continue;
        }
        if pad_seen && b != b'=' {
            return Err(KittyError::InvalidBase64);
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                pad_seen = true;
                64
            }
            _ => return Err(KittyError::InvalidBase64),
        };
        quad[qlen] = v;
        qlen += 1;
        if qlen == 4 {
            flush_quad(quad, out)?;
            qlen = 0;
        }
    }

    if qlen != 0 {
        // Allow unpadded final 2- or 3-character base64 groups (common in chunked streams).
        if qlen == 1 || pad_seen {
            return Err(KittyError::InvalidBase64);
        }
        while qlen < 4 {
            quad[qlen] = 64;
            qlen += 1;
        }
        flush_quad(quad, out)?;
    }

    Ok(())
}

fn flush_quad(q: [u8; 4], out: &mut Vec<u8>) -> Result<(), KittyError> {
    if q[0] == 64 || q[1] == 64 {
        return Err(KittyError::InvalidBase64);
    }
    out.push((q[0] << 2) | (q[1] >> 4));
    if q[2] != 64 {
        out.push((q[1] << 4) | (q[2] >> 2));
        if q[3] != 64 {
            out.push((q[2] << 6) | q[3]);
        }
    } else if q[3] != 64 {
        return Err(KittyError::InvalidBase64);
    }
    Ok(())
}

/// An image held in [`KittyGraphicsStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredImage {
    pub id: u32,
    pub format: KittyFormat,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    pub last_used: u64,
}

/// A placement of a stored image on the terminal cell grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImagePlacement {
    pub image_id: u32,
    pub placement_id: u32,
    pub col: usize,
    pub row: usize,
    pub cols: usize,
    pub rows: usize,
    pub z_index: i32,
}

impl ImagePlacement {
    /// Returns true if `(col, row)` falls within this placement's cell rectangle.
    pub fn contains(&self, col: usize, row: usize) -> bool {
        col >= self.col
            && col < self.col.saturating_add(self.cols)
            && row >= self.row
            && row < self.row.saturating_add(self.rows)
    }
}

struct PendingChunkedTransfer {
    initial_cmd: KittyImageCmd,
    b64_buf: Vec<u8>,
}

/// Bounded-memory Kitty Graphics image & placement store with LRU eviction
/// and multi-APC chunked base64 reassembly.
pub struct KittyGraphicsStore {
    max_bytes: usize,
    current_bytes: usize,
    tick: u64,
    next_auto_id: u32,
    images: Vec<StoredImage>,
    placements: Vec<ImagePlacement>,
    pending: Option<PendingChunkedTransfer>,
}

impl Default for KittyGraphicsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl KittyGraphicsStore {
    /// Creates a store with [`DEFAULT_MEMORY_CAP`].
    pub fn new() -> Self {
        Self::with_memory_limit(DEFAULT_MEMORY_CAP)
    }

    /// Creates a store bounded to `max_bytes` of image payload memory.
    pub fn with_memory_limit(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            current_bytes: 0,
            tick: 0,
            next_auto_id: 1,
            images: Vec::new(),
            placements: Vec::new(),
            pending: None,
        }
    }

    /// Total payload bytes currently stored.
    pub fn memory_used(&self) -> usize {
        self.current_bytes
    }

    /// Maximum payload bytes allowed before LRU eviction triggers.
    pub fn memory_limit(&self) -> usize {
        self.max_bytes
    }

    /// Number of stored images.
    pub fn image_count(&self) -> usize {
        self.images.len()
    }

    /// Whether a multi-APC chunked transfer (`m=1`) is currently in progress.
    pub fn has_pending_transfer(&self) -> bool {
        self.pending.is_some()
    }

    /// Active cell-grid placements.
    pub fn placements(&self) -> &[ImagePlacement] {
        &self.placements
    }

    /// Placements covering `(col, row)`.
    pub fn placements_at(&self, col: usize, row: usize) -> Vec<&ImagePlacement> {
        self.placements.iter().filter(|p| p.contains(col, row)).collect()
    }

    /// Looks up an image by ID and refreshes its LRU timestamp.
    pub fn get_image(&mut self, id: u32) -> Option<&StoredImage> {
        let idx = self.images.iter().position(|img| img.id == id)?;
        self.tick = self.tick.wrapping_add(1);
        self.images[idx].last_used = self.tick;
        Some(&self.images[idx])
    }

    /// Looks up an image by ID without mutating LRU order.
    pub fn peek_image(&self, id: u32) -> Option<&StoredImage> {
        self.images.iter().find(|img| img.id == id)
    }

    /// Parses and executes a raw Kitty Graphics APC sequence at `(cursor_col, cursor_row)`.
    ///
    /// Returns an optional APC response string (`\x1b_Gi=...;OK\x1b\\`) when not silenced by `q=`.
    pub fn process_apc(
        &mut self,
        raw: &[u8],
        cursor_col: usize,
        cursor_row: usize,
    ) -> Result<Option<String>, KittyError> {
        let cmd = parse_kitty_apc(raw)?;
        self.process_cmd(cmd, cursor_col, cursor_row)
    }

    /// Executes a parsed [`KittyImageCmd`] at `(cursor_col, cursor_row)`.
    pub fn process_cmd(
        &mut self,
        cmd: KittyImageCmd,
        cursor_col: usize,
        cursor_row: usize,
    ) -> Result<Option<String>, KittyError> {
        // Handle continuation chunks when a chunked transfer is already open.
        if let Some(mut pending) = self.pending.take() {
            // Bound buffered base64 size to ~2x memory cap so malformed streams cannot OOM.
            let max_b64 = self.max_bytes.saturating_mul(2).max(4096);
            if pending.b64_buf.len().saturating_add(cmd.payload_b64.len()) > max_b64 {
                return Err(KittyError::MemoryLimitExceeded);
            }
            pending.b64_buf.extend_from_slice(&cmd.payload_b64);
            if cmd.more_chunks {
                self.pending = Some(pending);
                return Ok(None);
            }
            let mut complete = pending.initial_cmd;
            complete.more_chunks = false;
            complete.payload_b64 = pending.b64_buf;
            return self.execute_complete(complete, cursor_col, cursor_row);
        }

        // Start a new chunked transfer if `m=1`.
        if cmd.more_chunks
            && matches!(
                cmd.action,
                KittyAction::Transmit | KittyAction::TransmitAndDisplay | KittyAction::Query
            )
        {
            let b64_buf = cmd.payload_b64.clone();
            let mut initial_cmd = cmd;
            initial_cmd.payload_b64.clear();
            self.pending = Some(PendingChunkedTransfer { initial_cmd, b64_buf });
            return Ok(None);
        }

        self.execute_complete(cmd, cursor_col, cursor_row)
    }

    fn execute_complete(
        &mut self,
        cmd: KittyImageCmd,
        cursor_col: usize,
        cursor_row: usize,
    ) -> Result<Option<String>, KittyError> {
        match cmd.action {
            KittyAction::Query => {
                let mut decoded = Vec::new();
                decode_base64(&cmd.payload_b64, &mut decoded)?;
                Ok(format_reply(cmd.image_id, cmd.placement_id, cmd.quiet, "OK"))
            }
            KittyAction::Delete => {
                let target = delete_target_from_cmd(&cmd, cursor_col, cursor_row);
                self.delete(target);
                Ok(None)
            }
            KittyAction::Put => {
                if self.get_image(cmd.image_id).is_none() {
                    return Err(KittyError::ImageNotFound(cmd.image_id));
                }
                self.place_image(
                    cmd.image_id,
                    cmd.placement_id,
                    cursor_col,
                    cursor_row,
                    cmd.cols,
                    cmd.rows,
                    cmd.z_index,
                );
                Ok(format_reply(cmd.image_id, cmd.placement_id, cmd.quiet, "OK"))
            }
            KittyAction::Transmit | KittyAction::TransmitAndDisplay => {
                let mut decoded = Vec::new();
                decode_base64(&cmd.payload_b64, &mut decoded)?;

                let data = if cmd.compressed {
                    let cap = self.max_bytes.min(MAX_SINGLE_IMAGE_BYTES);
                    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&decoded, cap)
                        .map_err(|_| KittyError::InvalidZlib)?
                } else {
                    decoded
                };

                validate_payload(cmd.format, cmd.width, cmd.height, &data)?;

                if data.len() > self.max_bytes || data.len() > MAX_SINGLE_IMAGE_BYTES {
                    return Err(KittyError::MemoryLimitExceeded);
                }

                let id = if cmd.image_id != 0 {
                    cmd.image_id
                } else {
                    let assigned = self.next_auto_id;
                    self.next_auto_id = self.next_auto_id.wrapping_add(1).max(1);
                    assigned
                };

                // If replacing an existing image with the same ID, subtract its size first.
                if let Some(pos) = self.images.iter().position(|img| img.id == id) {
                    let old = self.images.remove(pos);
                    self.current_bytes = self.current_bytes.saturating_sub(old.data.len());
                }

                self.evict_lru_to_fit(data.len());

                self.tick = self.tick.wrapping_add(1);
                self.current_bytes = self.current_bytes.saturating_add(data.len());
                self.images.push(StoredImage {
                    id,
                    format: cmd.format,
                    width: cmd.width,
                    height: cmd.height,
                    data,
                    last_used: self.tick,
                });

                if cmd.action == KittyAction::TransmitAndDisplay {
                    self.place_image(
                        id,
                        cmd.placement_id,
                        cursor_col,
                        cursor_row,
                        cmd.cols,
                        cmd.rows,
                        cmd.z_index,
                    );
                }

                Ok(format_reply(id, cmd.placement_id, cmd.quiet, "OK"))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn place_image(
        &mut self,
        image_id: u32,
        placement_id: u32,
        col: usize,
        row: usize,
        cols: u32,
        rows: u32,
        z_index: i32,
    ) {
        if placement_id != 0 {
            self.placements
                .retain(|p| !(p.image_id == image_id && p.placement_id == placement_id));
        }
        let cols = (cols as usize).max(1);
        let rows = (rows as usize).max(1);
        self.placements.push(ImagePlacement {
            image_id,
            placement_id,
            col,
            row,
            cols,
            rows,
            z_index,
        });
    }

    fn evict_lru_to_fit(&mut self, incoming: usize) {
        while self.current_bytes.saturating_add(incoming) > self.max_bytes {
            let Some((lru_idx, _)) =
                self.images.iter().enumerate().min_by_key(|(_, img)| img.last_used)
            else {
                break;
            };
            let evicted = self.images.remove(lru_idx);
            self.current_bytes = self.current_bytes.saturating_sub(evicted.data.len());
            self.placements.retain(|p| p.image_id != evicted.id);
        }
    }

    /// Deletes placements (and optionally frees underlying image data) per `a=d`.
    pub fn delete(&mut self, target: KittyDeleteTarget) {
        let mut freed_ids: Vec<u32> = Vec::new();
        let free_data = match target {
            KittyDeleteTarget::All { free_data } => {
                if free_data {
                    freed_ids.extend(self.images.iter().map(|i| i.id));
                }
                self.placements.clear();
                free_data
            }
            KittyDeleteTarget::ById { id, placement_id, free_data } => {
                self.placements.retain(|p| {
                    let hit = p.image_id == id
                        && placement_id.map_or(true, |pid| p.placement_id == pid);
                    !hit
                });
                if free_data && placement_id.is_none() {
                    freed_ids.push(id);
                }
                free_data
            }
            KittyDeleteTarget::AtCursor { col, row, free_data } => {
                self.placements.retain(|p| {
                    if p.contains(col, row) {
                        if free_data {
                            freed_ids.push(p.image_id);
                        }
                        false
                    } else {
                        true
                    }
                });
                free_data
            }
            KittyDeleteTarget::Column { col, free_data } => {
                self.placements.retain(|p| {
                    let hit = col >= p.col && col < p.col.saturating_add(p.cols);
                    if hit && free_data {
                        freed_ids.push(p.image_id);
                    }
                    !hit
                });
                free_data
            }
            KittyDeleteTarget::Row { row, free_data } => {
                self.placements.retain(|p| {
                    let hit = row >= p.row && row < p.row.saturating_add(p.rows);
                    if hit && free_data {
                        freed_ids.push(p.image_id);
                    }
                    !hit
                });
                free_data
            }
            KittyDeleteTarget::ZIndex { z, free_data } => {
                self.placements.retain(|p| {
                    if p.z_index == z {
                        if free_data {
                            freed_ids.push(p.image_id);
                        }
                        false
                    } else {
                        true
                    }
                });
                free_data
            }
        };

        if free_data && !freed_ids.is_empty() {
            let mut removed_bytes = 0usize;
            self.images.retain(|img| {
                let referenced = self.placements.iter().any(|p| p.image_id == img.id);
                if freed_ids.contains(&img.id) && !referenced {
                    removed_bytes = removed_bytes.saturating_add(img.data.len());
                    false
                } else {
                    true
                }
            });
            self.current_bytes = self.current_bytes.saturating_sub(removed_bytes);
        }
    }
}

fn validate_payload(
    format: KittyFormat,
    width: u32,
    height: u32,
    data: &[u8],
) -> Result<(), KittyError> {
    match format {
        KittyFormat::Png => {
            // Minimal PNG magic check (8-byte signature) so truncated garbage fails safely.
            const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
            if data.len() < PNG_SIG.len() || data[..8] != PNG_SIG {
                return Err(KittyError::InvalidDimensions);
            }
            Ok(())
        }
        KittyFormat::Rgb24 | KittyFormat::Rgba32 => {
            let bpp = format.bytes_per_pixel().unwrap_or(4);
            let expected = (width as usize)
                .checked_mul(height as usize)
                .and_then(|px| px.checked_mul(bpp))
                .ok_or(KittyError::InvalidDimensions)?;
            if expected == 0 || data.len() != expected {
                return Err(KittyError::InvalidDimensions);
            }
            Ok(())
        }
    }
}

fn delete_target_from_cmd(
    cmd: &KittyImageCmd,
    cursor_col: usize,
    cursor_row: usize,
) -> KittyDeleteTarget {
    let mode = cmd.delete_mode.unwrap_or(b'a');
    let free_data = mode.is_ascii_uppercase();
    match mode.to_ascii_lowercase() {
        b'i' => KittyDeleteTarget::ById {
            id: cmd.image_id,
            placement_id: (cmd.placement_id != 0).then_some(cmd.placement_id),
            free_data,
        },
        b'c' => KittyDeleteTarget::AtCursor { col: cursor_col, row: cursor_row, free_data },
        b'x' => KittyDeleteTarget::Column { col: cmd.cols as usize, free_data },
        b'y' => KittyDeleteTarget::Row { row: cmd.rows as usize, free_data },
        b'z' => KittyDeleteTarget::ZIndex { z: cmd.z_index, free_data },
        _ => KittyDeleteTarget::All { free_data },
    }
}

fn format_reply(image_id: u32, placement_id: u32, quiet: u8, status: &str) -> Option<String> {
    if quiet >= 1 && status == "OK" {
        return None;
    }
    if quiet >= 2 {
        return None;
    }
    if image_id == 0 {
        return None;
    }
    if placement_id != 0 {
        Some(format!("\x1b_Gi={image_id},p={placement_id};{status}\x1b\\"))
    } else {
        Some(format!("\x1b_Gi={image_id};{status}\x1b\\"))
    }
}

// ============================================================================
// Kitty Keyboard Protocol (CSI u)
// ============================================================================

/// Flag 1: Disambiguate escape codes (Esc, Ctrl/Alt combos, modified Enter/Tab/Backspace).
pub const DISAMBIGUATE: u8 = 1 << 0;
/// Flag 2: Report event types (press=1, repeat=2, release=3).
pub const REPORT_EVENTS: u8 = 1 << 1;
/// Flag 4: Report alternate keys (shifted key and base layout key).
pub const REPORT_ALTERNATE: u8 = 1 << 2;
/// Flag 8: Report all keys as escape codes (`CSI u`).
pub const REPORT_ALL_KEYS: u8 = 1 << 3;
/// Flag 16: Report associated text codepoint.
pub const REPORT_TEXT: u8 = 1 << 4;

/// Modifier bitmask bits matching the Kitty keyboard protocol (`modifiers + 1` on the wire).
pub const MOD_SHIFT: u8 = 1 << 0;
pub const MOD_ALT: u8 = 1 << 1;
pub const MOD_CTRL: u8 = 1 << 2;
pub const MOD_SUPER: u8 = 1 << 3;
pub const MOD_HYPER: u8 = 1 << 4;
pub const MOD_META: u8 = 1 << 5;
pub const MOD_CAPS_LOCK: u8 = 1 << 6;
pub const MOD_NUM_LOCK: u8 = 1 << 7;

/// Key event transition reported when [`REPORT_EVENTS`] is enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum KeyEventType {
    #[default]
    Press = 1,
    Repeat = 2,
    Release = 3,
}

/// Key press/repeat/release descriptor for [`encode_kitty_key`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KittyKey {
    /// Primary Unicode codepoint (or functional key codepoint: 27=Esc, 13=Enter, 9=Tab, 127=Backspace).
    pub codepoint: u32,
    /// Shifted key codepoint (used when [`REPORT_ALTERNATE`] is active).
    pub shifted_codepoint: Option<u32>,
    /// Base layout key codepoint (used when [`REPORT_ALTERNATE`] is active).
    pub base_layout_codepoint: Option<u32>,
    /// Bitmask of `MOD_*` flags.
    pub modifiers: u8,
    /// Press, repeat, or release.
    pub event_type: KeyEventType,
    /// Optional associated text character (used when [`REPORT_TEXT`] is active).
    pub text: Option<char>,
}

impl KittyKey {
    /// Convenience constructor for a simple key press.
    pub const fn press(codepoint: u32, modifiers: u8) -> Self {
        Self {
            codepoint,
            shifted_codepoint: None,
            base_layout_codepoint: None,
            modifiers,
            event_type: KeyEventType::Press,
            text: None,
        }
    }
}

/// Bounded flags stack for Kitty keyboard protocol (`CSI > flags u`, `CSI < n u`, `CSI = flags ; mode u`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KittyKeyboardStack {
    stack: Vec<u8>,
}

impl KittyKeyboardStack {
    pub fn new() -> Self {
        Self { stack: Vec::new() }
    }

    /// Active flags at the top of the stack (0 if empty).
    pub fn current(&self) -> u8 {
        self.stack.last().copied().unwrap_or(0)
    }

    /// Number of entries currently on the stack.
    pub fn len(&self) -> usize {
        self.stack.len()
    }

    /// Whether the stack is empty.
    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    /// Pushes `flags` onto the stack (`CSI > flags u`), evicting the oldest entry if full.
    pub fn push(&mut self, flags: u8) {
        if self.stack.len() >= MAX_KEYBOARD_STACK_DEPTH {
            self.stack.remove(0);
        }
        self.stack.push(flags & 0x1F);
    }

    /// Pops `count` entries from the stack (`CSI < count u`, 0 treated as 1).
    pub fn pop(&mut self, count: usize) {
        let n = count.max(1).min(self.stack.len());
        let keep = self.stack.len() - n;
        self.stack.truncate(keep);
    }

    /// Mutates the current top entry (`CSI = flags ; mode u`):
    /// - `mode == 1`: replace
    /// - `mode == 2`: bitwise OR
    /// - `mode == 3`: bitwise AND NOT
    pub fn set_mode(&mut self, flags: u8, mode: u8) {
        let masked = flags & 0x1F;
        if self.stack.is_empty() {
            self.stack.push(0);
        }
        if let Some(top) = self.stack.last_mut() {
            match mode {
                1 => *top = masked,
                2 => *top |= masked,
                3 => *top &= !masked,
                _ => {}
            }
        }
    }

    /// Formats the response to `CSI ? u` (`\x1b[?<flags>u`).
    pub fn query_reply(&self) -> String {
        format!("\x1b[?{}u", self.current())
    }

    /// Clears the stack back to legacy mode (flags = 0).
    pub fn reset(&mut self) {
        self.stack.clear();
    }
}

/// Encodes a [`KittyKey`] according to the active Kitty keyboard protocol `flags`.
///
/// When `flags == 0`, falls back to legacy VT/xterm byte encoding.
pub fn encode_kitty_key(key: &KittyKey, flags: u8) -> Vec<u8> {
    let report_events = (flags & REPORT_EVENTS) != 0;
    let report_all = (flags & REPORT_ALL_KEYS) != 0;
    let disambiguate = (flags & DISAMBIGUATE) != 0;
    let report_alt = (flags & REPORT_ALTERNATE) != 0;
    let report_text = (flags & REPORT_TEXT) != 0;

    // Release events are never sent unless REPORT_EVENTS is enabled.
    if key.event_type == KeyEventType::Release && !report_events {
        return Vec::new();
    }

    let non_shift_mods = key.modifiers & !(MOD_SHIFT | MOD_CAPS_LOCK | MOD_NUM_LOCK);
    let is_legacy_ctrl_char = matches!(key.codepoint, 9 | 13 | 27 | 127);

    let use_csi_u = if flags == 0 {
        false
    } else if report_all {
        true
    } else if report_events && key.event_type != KeyEventType::Press {
        true
    } else if disambiguate {
        key.codepoint == 27
            || non_shift_mods != 0
            || (is_legacy_ctrl_char && key.modifiers != 0)
    } else {
        false
    };

    if !use_csi_u {
        return encode_legacy(key);
    }

    let mut out = String::from("\x1b[");
    out.push_str(&format!("{}", key.codepoint));

    if report_alt && (key.shifted_codepoint.is_some() || key.base_layout_codepoint.is_some()) {
        out.push(':');
        if let Some(shifted) = key.shifted_codepoint {
            out.push_str(&format!("{shifted}"));
        }
        if let Some(base) = key.base_layout_codepoint {
            out.push(':');
            out.push_str(&format!("{base}"));
        }
    }

    let include_event = report_events && key.event_type != KeyEventType::Press;
    let include_text =
        report_text && key.event_type != KeyEventType::Release && key.text.is_some();
    let include_mods = key.modifiers != 0 || include_event || include_text;

    if include_mods {
        let wire_mod = (key.modifiers as u16) + 1;
        out.push(';');
        out.push_str(&format!("{wire_mod}"));
        if include_event {
            out.push(':');
            out.push_str(&format!("{}", key.event_type as u8));
        }
    }

    if include_text {
        if let Some(ch) = key.text {
            out.push(';');
            out.push_str(&format!("{}", ch as u32));
        }
    }

    out.push('u');
    out.into_bytes()
}

fn encode_legacy(key: &KittyKey) -> Vec<u8> {
    if key.event_type == KeyEventType::Release {
        return Vec::new();
    }
    let mut out = Vec::new();
    if (key.modifiers & MOD_ALT) != 0 {
        out.push(0x1b);
    }
    if (key.modifiers & MOD_CTRL) != 0 {
        if let Some(c) = char::from_u32(key.codepoint) {
            let lower = c.to_ascii_lowercase();
            if lower.is_ascii_lowercase() {
                out.push((lower as u8) - b'a' + 1);
                return out;
            }
        }
    }
    if let Some(c) = char::from_u32(key.codepoint) {
        let mut buf = [0u8; 4];
        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn b64_encode(input: &[u8]) -> Vec<u8> {
        const TBL: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = Vec::new();
        let mut i = 0;
        while i < input.len() {
            let b0 = input[i];
            let b1 = if i + 1 < input.len() { input[i + 1] } else { 0 };
            let b2 = if i + 2 < input.len() { input[i + 2] } else { 0 };
            out.push(TBL[(b0 >> 2) as usize]);
            out.push(TBL[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize]);
            if i + 1 < input.len() {
                out.push(TBL[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize]);
            } else {
                out.push(b'=');
            }
            if i + 2 < input.len() {
                out.push(TBL[(b2 & 0x3F) as usize]);
            } else {
                out.push(b'=');
            }
            i += 3;
        }
        out
    }

    fn make_apc(ctrl: &str, raw_payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"\x1b_G");
        out.extend_from_slice(ctrl.as_bytes());
        out.push(b';');
        out.extend_from_slice(&b64_encode(raw_payload));
        out.extend_from_slice(b"\x1b\\");
        out
    }

    #[test]
    fn chunked_multi_apc_base64_reassembly_and_placement() {
        let mut store = KittyGraphicsStore::new();
        // 2x2 RGBA32 = 16 bytes
        let pixels: Vec<u8> = (0u8..16).collect();
        let b64 = b64_encode(&pixels);
        let mid = b64.len() / 2;

        let mut chunk1 = Vec::new();
        chunk1.extend_from_slice(b"\x1b_Ga=T,f=32,s=2,v=2,i=42,p=7,c=4,r=2,m=1;");
        chunk1.extend_from_slice(&b64[..mid]);
        chunk1.extend_from_slice(b"\x1b\\");

        let mut chunk2 = Vec::new();
        chunk2.extend_from_slice(b"\x1b_Gm=0;");
        chunk2.extend_from_slice(&b64[mid..]);
        chunk2.extend_from_slice(b"\x1b\\");

        assert_eq!(store.process_apc(&chunk1, 3, 5).unwrap(), None);
        assert!(store.has_pending_transfer());
        assert_eq!(store.image_count(), 0);

        let reply = store.process_apc(&chunk2, 3, 5).unwrap();
        assert_eq!(reply.as_deref(), Some("\x1b_Gi=42,p=7;OK\x1b\\"));
        assert!(!store.has_pending_transfer());
        assert_eq!(store.image_count(), 1);
        assert_eq!(store.memory_used(), 16);

        let img = store.peek_image(42).unwrap();
        assert_eq!(img.format, KittyFormat::Rgba32);
        assert_eq!(img.data, pixels);

        assert_eq!(store.placements().len(), 1);
        assert_eq!(store.placements_at(3, 5).len(), 1);
        assert_eq!(store.placements_at(6, 6).len(), 1);
        assert_eq!(store.placements_at(7, 6).len(), 0);
    }

    #[test]
    fn rgb24_and_png_formats_and_delete_actions() {
        let mut store = KittyGraphicsStore::new();
        // 2x1 RGB24 = 6 bytes
        let rgb = [1u8, 2, 3, 4, 5, 6];
        let apc_rgb = make_apc("a=T,f=24,s=2,v=1,i=10,c=2,r=1", &rgb);
        store.process_apc(&apc_rgb, 0, 0).unwrap();
        assert_eq!(store.peek_image(10).unwrap().format, KittyFormat::Rgb24);

        // Minimal valid PNG header
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
        let apc_png = make_apc("a=T,f=100,i=11,c=3,r=2", &png);
        store.process_apc(&apc_png, 5, 5).unwrap();
        assert_eq!(store.peek_image(11).unwrap().format, KittyFormat::Png);
        assert_eq!(store.placements().len(), 2);

        // Delete image 10 placement AND free its data (d=I)
        store.process_apc(b"\x1b_Ga=d,d=I,i=10\x1b\\", 0, 0).unwrap();
        assert!(store.peek_image(10).is_none());
        assert!(store.peek_image(11).is_some());
        assert_eq!(store.placements().len(), 1);

        // Delete all placements (d=a keeps data)
        store.process_apc(b"\x1b_Ga=d,d=a\x1b\\", 0, 0).unwrap();
        assert_eq!(store.placements().len(), 0);
        assert!(store.peek_image(11).is_some());

        // Delete all + free data (d=A)
        store.process_apc(b"\x1b_Ga=d,d=A\x1b\\", 0, 0).unwrap();
        assert_eq!(store.image_count(), 0);
        assert_eq!(store.memory_used(), 0);
    }

    #[test]
    fn bounded_memory_lru_eviction() {
        // Cap at 16 bytes: fits two 8-byte images, third evicts the LRU one.
        let mut store = KittyGraphicsStore::with_memory_limit(16);
        let px8 = [0xAAu8; 8]; // 2x1 RGBA32

        store.process_apc(&make_apc("a=T,f=32,s=2,v=1,i=1", &px8), 0, 0).unwrap();
        store.process_apc(&make_apc("a=T,f=32,s=2,v=1,i=2", &px8), 1, 0).unwrap();
        assert_eq!(store.memory_used(), 16);

        // Touch image 1 so image 2 becomes least recently used.
        assert!(store.get_image(1).is_some());

        // Insert image 3 (8 bytes): must evict image 2 (and its placement), keeping 1 & 3.
        store.process_apc(&make_apc("a=T,f=32,s=2,v=1,i=3", &px8), 2, 0).unwrap();
        assert_eq!(store.memory_used(), 16);
        assert!(store.peek_image(1).is_some());
        assert!(store.peek_image(2).is_none());
        assert!(store.peek_image(3).is_some());
        assert_eq!(store.placements().len(), 2);
        assert!(store.placements().iter().all(|p| p.image_id != 2));
    }

    #[test]
    fn malformed_apc_zero_panic_safety() {
        let mut store = KittyGraphicsStore::with_memory_limit(64);
        let bad_inputs: &[&[u8]] = &[
            b"",
            b"\x1b_",
            b"\x1b_G",
            b"\x1b_Xfoo\x1b\\",
            b"\x1b_G===\x1b\\",
            b"\x1b_Ga=t,f=999;\x1b\\",
            b"\x1b_Ga=t,f=32,s=4294967295,v=4294967295;AAAA\x1b\\",
            b"\x1b_Ga=t,f=32,s=1,v=1;!!!not-base64!!!\x1b\\",
            b"\x1b_Ga=t,f=100;AAAA\x1b\\",
            b"\x1b_Ga=t,t=f,f=32,s=1,v=1;AAAAAA==\x1b\\",
            b"\x1b_Ga=z;\x1b\\",
            b"\x1b_Ga=p,i=999\x1b\\",
        ];
        for raw in bad_inputs {
            assert!(store.process_apc(raw, 0, 0).is_err(), "expected err for {:?}", raw);
        }
        assert_eq!(store.image_count(), 0);
        assert_eq!(store.memory_used(), 0);
    }

    #[test]
    fn kitty_keyboard_csi_u_encoding_and_stack() {
        // Legacy mode (flags = 0)
        assert_eq!(encode_kitty_key(&KittyKey::press('a' as u32, 0), 0), b"a");
        assert_eq!(encode_kitty_key(&KittyKey::press('a' as u32, MOD_CTRL), 0), vec![0x01]);
        assert_eq!(encode_kitty_key(&KittyKey::press('a' as u32, MOD_ALT), 0), b"\x1ba");

        // DISAMBIGUATE: Esc, Ctrl+a, Shift+Enter use CSI u; plain 'a' stays 'a'
        assert_eq!(encode_kitty_key(&KittyKey::press('a' as u32, 0), DISAMBIGUATE), b"a");
        assert_eq!(encode_kitty_key(&KittyKey::press(27, 0), DISAMBIGUATE), b"\x1b[27u");
        assert_eq!(
            encode_kitty_key(&KittyKey::press('a' as u32, MOD_CTRL), DISAMBIGUATE),
            b"\x1b[97;5u"
        );
        assert_eq!(
            encode_kitty_key(&KittyKey::press(13, MOD_SHIFT), DISAMBIGUATE),
            b"\x1b[13;2u"
        );

        // REPORT_ALL_KEYS: even plain 'a' becomes CSI 97 u
        assert_eq!(
            encode_kitty_key(&KittyKey::press('a' as u32, 0), REPORT_ALL_KEYS),
            b"\x1b[97u"
        );

        // REPORT_EVENTS: release and repeat include :3 / :2; without flag release is dropped
        let release_a = KittyKey {
            event_type: KeyEventType::Release,
            ..KittyKey::press('a' as u32, MOD_CTRL)
        };
        assert_eq!(encode_kitty_key(&release_a, DISAMBIGUATE), Vec::<u8>::new());
        assert_eq!(
            encode_kitty_key(&release_a, DISAMBIGUATE | REPORT_EVENTS),
            b"\x1b[97;5:3u"
        );

        // REPORT_ALTERNATE: shifted + base layout codepoints
        let alt_key = KittyKey {
            codepoint: 'a' as u32,
            shifted_codepoint: Some('A' as u32),
            base_layout_codepoint: Some('q' as u32),
            modifiers: MOD_SHIFT,
            event_type: KeyEventType::Press,
            text: Some('A'),
        };
        assert_eq!(
            encode_kitty_key(&alt_key, REPORT_ALL_KEYS | REPORT_ALTERNATE | REPORT_TEXT),
            b"\x1b[97:65:113;2;65u"
        );

        // Flags stack push / set_mode / query / pop
        let mut stack = KittyKeyboardStack::new();
        assert_eq!(stack.current(), 0);
        assert_eq!(stack.query_reply(), "\x1b[?0u");
        stack.push(DISAMBIGUATE);
        assert_eq!(stack.current(), DISAMBIGUATE);
        stack.push(DISAMBIGUATE | REPORT_EVENTS);
        assert_eq!(stack.query_reply(), "\x1b[?3u");
        stack.set_mode(REPORT_ALL_KEYS, 2); // OR
        assert_eq!(stack.current(), DISAMBIGUATE | REPORT_EVENTS | REPORT_ALL_KEYS);
        stack.set_mode(REPORT_EVENTS, 3); // AND NOT
        assert_eq!(stack.current(), DISAMBIGUATE | REPORT_ALL_KEYS);
        stack.pop(1);
        assert_eq!(stack.current(), DISAMBIGUATE);
        stack.pop(10);
        assert_eq!(stack.current(), 0);
    }
}
