// SPDX-License-Identifier: GPL-3.0-only
//! Resumable download manager (`#![no_std]` + `alloc`).
//!
//! Tracks active, paused, completed, and failed downloads with:
//! - HTTP `Range: bytes=N-` resume offset generation and `206`/`200` response handling
//! - Integer EWMA transfer speed (bytes/sec) and ETA estimation
//! - Strict filename sanitization (blocks path traversal, control chars, reserved names)
//! - Built-in incremental FNV-1a 64-bit and FIPS 180-4 SHA-256 digest verification + custom hook

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Unique identifier for a tracked download.
pub type DownloadId = u64;

/// Lifecycle state of a download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState {
    Active,
    Paused,
    Completed,
    Failed,
}

/// Failure reason for a download operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadError {
    NotFound,
    InvalidState,
    DigestMismatch,
    SizeMismatch { expected: u64, actual: u64 },
    Network(String),
}

/// Expected cryptographic or non-cryptographic digest for integrity verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectedDigest {
    Fnv1a64(u64),
    Sha256([u8; 32]),
}

/// Outcome of digest verification at download completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DigestStatus {
    Verified,
    Mismatch,
    NotConfigured,
}

/// Incremental 64-bit FNV-1a hasher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fnv1a64Hasher {
    state: u64,
}

impl Default for Fnv1a64Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Fnv1a64Hasher {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    pub const fn new() -> Self {
        Self {
            state: Self::OFFSET_BASIS,
        }
    }

    pub fn update(&mut self, data: &[u8]) {
        for &b in data {
            self.state ^= b as u64;
            self.state = self.state.wrapping_mul(Self::PRIME);
        }
    }

    pub const fn finish(&self) -> u64 {
        self.state
    }
}

/// Incremental pure-Rust FIPS 180-4 SHA-256 hasher (`#![no_std]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sha256Hasher {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_len: u64,
}

impl Default for Sha256Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256Hasher {
    const INIT: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    const K: [u32; 64] = [
        0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5,
        0x3956_c25b, 0x59f1_11f1, 0x923f_82a4, 0xab1c_5ed5,
        0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3,
        0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174,
        0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc,
        0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da,
        0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
        0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967,
        0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13,
        0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85,
        0xa2bf_e8a1, 0xa81a_664b, 0xc24b_8b70, 0xc76c_51a3,
        0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070,
        0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5,
        0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
        0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208,
        0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7, 0xc671_78f2,
    ];

    pub const fn new() -> Self {
        Self {
            state: Self::INIT,
            block: [0u8; 64],
            block_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.block_len > 0 {
            let need = 64 - self.block_len;
            let take = data.len().min(need);
            self.block[self.block_len..self.block_len + take].copy_from_slice(&data[..take]);
            self.block_len += take;
            data = &data[take..];
            if self.block_len == 64 {
                let blk = self.block;
                Self::compress(&mut self.state, &blk);
                self.block_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut blk = [0u8; 64];
            blk.copy_from_slice(&data[..64]);
            Self::compress(&mut self.state, &blk);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.block_len = data.len();
        }
    }

    /// Computes the SHA-256 digest of all bytes fed so far without mutating `self`.
    pub fn finish(&self) -> [u8; 32] {
        let mut st = self.state;
        let mut blk = [0u8; 64];
        blk[..self.block_len].copy_from_slice(&self.block[..self.block_len]);
        blk[self.block_len] = 0x80;
        if self.block_len >= 56 {
            Self::compress(&mut st, &blk);
            blk = [0u8; 64];
        }
        let bit_len = self.total_len.wrapping_mul(8);
        blk[56..64].copy_from_slice(&bit_len.to_be_bytes());
        Self::compress(&mut st, &blk);

        let mut out = [0u8; 32];
        for (i, &word) in st.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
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
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(Self::K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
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
}

/// Sanitizes a suggested download filename to prevent path traversal, control-character
/// injection, hidden dotfiles, and OS-reserved filenames.
pub fn sanitize_filename(raw: &str) -> String {
    // Strip URL query/fragment if a URL or query string (`?k=v`) was supplied.
    let without_frag = raw.split('#').next().unwrap_or("");
    let without_query = if let Some((head, query)) = without_frag.split_once('?') {
        if raw.contains("://") || query.contains('=') {
            head
        } else {
            without_frag
        }
    } else {
        without_frag
    };
    // Take only the final path segment across both POSIX and Windows separators.
    let tail = without_query
        .rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or("");

    let mut clean = String::new();
    for ch in tail.chars() {
        let forbidden = ch.is_control()
            || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*');
        if forbidden {
            if !clean.ends_with('_') {
                clean.push('_');
            }
        } else {
            clean.push(ch);
        }
    }

    // Collapse any remaining ".." runs to prevent traversal tricks.
    while clean.contains("..") {
        clean = clean.replace("..", "_");
    }

    // Trim leading/trailing dots, spaces, and underscores-from-dots that leave empty names.
    let trimmed = clean.trim_matches(|c: char| c == '.' || c.is_ascii_whitespace());
    let mut name = String::from(trimmed);

    if name.is_empty() || name.chars().all(|c| c == '_') {
        return String::from("download");
    }

    // Guard Windows/DOS reserved device stems (CON, PRN, AUX, NUL, COM1..9, LPT1..9).
    let stem = name.split('.').next().unwrap_or("");
    let stem_upper = stem.to_ascii_uppercase();
    let is_reserved = matches!(
        stem_upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_reserved {
        name.insert(0, '_');
    }

    // Cap filename length to 180 bytes while preserving a short extension if present.
    const MAX_LEN: usize = 180;
    if name.len() > MAX_LEN {
        if let Some(dot) = name.rfind('.') {
            let ext = &name[dot..];
            if ext.len() <= 16 && dot > 0 {
                let mut prefix_end = MAX_LEN - ext.len();
                while prefix_end > 0 && !name.is_char_boundary(prefix_end) {
                    prefix_end -= 1;
                }
                // Drop dots at the cut so the prefix and `ext` cannot form `..`.
                let mut shortened = String::from(name[..prefix_end].trim_end_matches('.'));
                shortened.push_str(ext);
                return shortened;
            }
        }
        let mut end = MAX_LEN;
        while end > 0 && !name.is_char_boundary(end) {
            end -= 1;
        }
        name.truncate(end);
        let kept = name.trim_end_matches('.').len();
        name.truncate(kept);
    }

    name
}

/// State and telemetry for a single tracked download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadItem {
    pub id: DownloadId,
    pub url: String,
    pub filename: String,
    pub state: DownloadState,
    pub bytes_received: u64,
    pub total_bytes: Option<u64>,
    /// Smoothed transfer speed in bytes per second (EWMA, alpha = 1/4).
    pub speed_bps: u64,
    pub accepts_ranges: bool,
    pub expected_digest: Option<ExpectedDigest>,
    pub last_error: Option<DownloadError>,
    last_sample_ms: u64,
    fnv1a: Fnv1a64Hasher,
    sha256: Sha256Hasher,
}

impl DownloadItem {
    /// Byte offset `N` from which this download can resume.
    pub fn resume_offset(&self) -> u64 {
        self.bytes_received
    }

    /// Formats the HTTP `Range: bytes=N-` header if the download has partial bytes
    /// and is not yet completed; returns `None` for fresh or completed downloads.
    pub fn resume_header(&self) -> Option<String> {
        if self.bytes_received == 0 || self.state == DownloadState::Completed {
            return None;
        }
        Some(format!("Range: bytes={}-", self.bytes_received))
    }

    /// Estimated seconds remaining based on `total_bytes` and EWMA `speed_bps`.
    pub fn eta_seconds(&self) -> Option<u64> {
        let total = self.total_bytes?;
        if self.bytes_received >= total {
            return Some(0);
        }
        if self.speed_bps == 0 {
            return None;
        }
        let remaining = total - self.bytes_received;
        Some((remaining + self.speed_bps - 1) / self.speed_bps)
    }

    /// Progress in permille (`0..=1000`), or `None` if `total_bytes` is unknown or zero.
    pub fn progress_permille(&self) -> Option<u16> {
        let total = self.total_bytes.filter(|&t| t > 0)?;
        let clamped = self.bytes_received.min(total) as u128;
        Some(((clamped * 1000) / (total as u128)) as u16)
    }

    /// Current FNV-1a 64-bit digest of all received bytes.
    pub fn fnv1a64(&self) -> u64 {
        self.fnv1a.finish()
    }

    /// Current SHA-256 digest of all received bytes.
    pub fn sha256(&self) -> [u8; 32] {
        self.sha256.finish()
    }
}

/// Manages a collection of resumable downloads.
#[derive(Debug, Default)]
pub struct DownloadManager {
    next_id: DownloadId,
    items: Vec<DownloadItem>,
}

impl DownloadManager {
    pub const fn new() -> Self {
        Self {
            next_id: 1,
            items: Vec::new(),
        }
    }

    /// Starts tracking a new download and returns its [`DownloadId`].
    pub fn start(
        &mut self,
        url: &str,
        suggested_filename: &str,
        total_bytes: Option<u64>,
        expected_digest: Option<ExpectedDigest>,
        now_ms: u64,
    ) -> DownloadId {
        let id = self.next_id;
        self.next_id += 1;
        let filename = sanitize_filename(suggested_filename);
        self.items.push(DownloadItem {
            id,
            url: String::from(url),
            filename,
            state: DownloadState::Active,
            bytes_received: 0,
            total_bytes,
            speed_bps: 0,
            accepts_ranges: true,
            expected_digest,
            last_error: None,
            last_sample_ms: now_ms,
            fnv1a: Fnv1a64Hasher::new(),
            sha256: Sha256Hasher::new(),
        });
        id
    }

    /// Applies HTTP response headers after starting or resuming a download.
    ///
    /// - `206 Partial Content`: preserves `bytes_received` and updates `total_bytes` to
    ///   `bytes_received + content_length` (if `content_length` is provided).
    /// - `200 OK`: if resuming from a non-zero offset, resets `bytes_received` and hashers
    ///   because the server ignored `Range` and is sending the full entity from byte 0.
    pub fn apply_server_response(
        &mut self,
        id: DownloadId,
        status_code: u16,
        content_length: Option<u64>,
        accepts_ranges: bool,
    ) -> Result<(), DownloadError> {
        let item = self.get_mut(id).ok_or(DownloadError::NotFound)?;
        item.accepts_ranges = accepts_ranges;
        match status_code {
            206 => {
                if let Some(rem) = content_length {
                    item.total_bytes = Some(item.bytes_received.saturating_add(rem));
                }
                Ok(())
            }
            200 => {
                if item.bytes_received > 0 {
                    item.bytes_received = 0;
                    item.fnv1a = Fnv1a64Hasher::new();
                    item.sha256 = Sha256Hasher::new();
                    item.speed_bps = 0;
                }
                if content_length.is_some() {
                    item.total_bytes = content_length;
                }
                Ok(())
            }
            _ => {
                let err = DownloadError::Network(format!("unexpected HTTP status {}", status_code));
                item.state = DownloadState::Failed;
                item.last_error = Some(err.clone());
                Err(err)
            }
        }
    }

    /// Feeds a received byte chunk into an active download, updating byte counts,
    /// incremental FNV-1a/SHA-256 hashers, and EWMA transfer speed.
    pub fn on_chunk(
        &mut self,
        id: DownloadId,
        data: &[u8],
        now_ms: u64,
    ) -> Result<(), DownloadError> {
        let item = self.get_mut(id).ok_or(DownloadError::NotFound)?;
        if item.state != DownloadState::Active {
            return Err(DownloadError::InvalidState);
        }
        if !data.is_empty() {
            item.bytes_received = item.bytes_received.saturating_add(data.len() as u64);
            item.fnv1a.update(data);
            item.sha256.update(data);
        }

        let dt_ms = now_ms.saturating_sub(item.last_sample_ms);
        if dt_ms > 0 && !data.is_empty() {
            let inst_bps = ((data.len() as u128) * 1000 / (dt_ms as u128)) as u64;
            item.speed_bps = if item.speed_bps == 0 {
                inst_bps
            } else {
                // Integer EWMA with alpha = 1/4: 0.75 * old + 0.25 * inst
                ((item.speed_bps as u128 * 3 + inst_bps as u128) / 4) as u64
            };
            item.last_sample_ms = now_ms;
        }
        Ok(())
    }

    /// Pauses an active download, preserving its byte offset and incremental hash state.
    pub fn pause(&mut self, id: DownloadId) -> bool {
        let Some(item) = self.get_mut(id) else {
            return false;
        };
        if item.state != DownloadState::Active {
            return false;
        }
        item.state = DownloadState::Paused;
        item.speed_bps = 0;
        true
    }

    /// Resumes a paused or failed download, resetting the speed sample clock to `now_ms`.
    /// Returns `Ok(Some("Range: bytes=N-"))` if resuming from a non-zero offset,
    /// or `Ok(None)` if starting from byte 0.
    pub fn resume(
        &mut self,
        id: DownloadId,
        now_ms: u64,
    ) -> Result<Option<String>, DownloadError> {
        let item = self.get_mut(id).ok_or(DownloadError::NotFound)?;
        if !matches!(item.state, DownloadState::Paused | DownloadState::Failed) {
            return Err(DownloadError::InvalidState);
        }
        item.state = DownloadState::Active;
        item.last_error = None;
        item.last_sample_ms = now_ms;
        Ok(item.resume_header())
    }

    /// Marks an active download as completed after validating total length (if known)
    /// and any configured [`ExpectedDigest`].
    pub fn finish(&mut self, id: DownloadId) -> Result<DigestStatus, DownloadError> {
        let item = self.get_mut(id).ok_or(DownloadError::NotFound)?;
        if item.state != DownloadState::Active {
            return Err(DownloadError::InvalidState);
        }
        if let Some(expected_total) = item.total_bytes {
            if item.bytes_received != expected_total {
                let err = DownloadError::SizeMismatch {
                    expected: expected_total,
                    actual: item.bytes_received,
                };
                item.state = DownloadState::Failed;
                item.last_error = Some(err.clone());
                return Err(err);
            }
        }

        let status = match item.expected_digest {
            None => DigestStatus::NotConfigured,
            Some(ExpectedDigest::Fnv1a64(expected)) => {
                if item.fnv1a.finish() == expected {
                    DigestStatus::Verified
                } else {
                    DigestStatus::Mismatch
                }
            }
            Some(ExpectedDigest::Sha256(expected)) => {
                if item.sha256.finish() == expected {
                    DigestStatus::Verified
                } else {
                    DigestStatus::Mismatch
                }
            }
        };

        if status == DigestStatus::Mismatch {
            item.state = DownloadState::Failed;
            item.last_error = Some(DownloadError::DigestMismatch);
            return Err(DownloadError::DigestMismatch);
        }

        item.state = DownloadState::Completed;
        item.speed_bps = 0;
        Ok(status)
    }

    /// Finalizes a download using a custom digest verification hook `verifier(fnv1a64, sha256)`.
    pub fn finish_with_verifier<F>(
        &mut self,
        id: DownloadId,
        verifier: F,
    ) -> Result<DigestStatus, DownloadError>
    where
        F: FnOnce(u64, [u8; 32]) -> bool,
    {
        let (fnv, sha) = {
            let item = self.get(id).ok_or(DownloadError::NotFound)?;
            if item.state != DownloadState::Active {
                return Err(DownloadError::InvalidState);
            }
            (item.fnv1a64(), item.sha256())
        };
        if !verifier(fnv, sha) {
            self.fail(id, DownloadError::DigestMismatch);
            return Err(DownloadError::DigestMismatch);
        }
        self.finish(id).map(|_| DigestStatus::Verified)
    }

    /// Transitions a download to [`DownloadState::Failed`] with `err`.
    pub fn fail(&mut self, id: DownloadId, err: DownloadError) -> bool {
        let Some(item) = self.get_mut(id) else {
            return false;
        };
        item.state = DownloadState::Failed;
        item.speed_bps = 0;
        item.last_error = Some(err);
        true
    }

    pub fn get(&self, id: DownloadId) -> Option<&DownloadItem> {
        self.items.iter().find(|i| i.id == id)
    }

    fn get_mut(&mut self, id: DownloadId) -> Option<&mut DownloadItem> {
        self.items.iter_mut().find(|i| i.id == id)
    }

    pub fn list(&self) -> &[DownloadItem] {
        &self.items
    }

    pub fn count_by_state(&self, state: DownloadState) -> usize {
        self.items.iter().filter(|i| i.state == state).count()
    }

    pub fn remove(&mut self, id: DownloadId) -> Option<DownloadItem> {
        let pos = self.items.iter().position(|i| i.id == id)?;
        Some(self.items.remove(pos))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_traversal_control_chars_and_reserved_names() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("..\\..\\windows\\system32\\cmd.exe"), "cmd.exe");
        assert_eq!(sanitize_filename("archive.tar.gz?token=secret#frag"), "archive.tar.gz");
        assert_eq!(sanitize_filename("..."), "download");
        assert_eq!(sanitize_filename("   \r\n\t  "), "download");
        assert_eq!(sanitize_filename(".env"), "env");
        assert_eq!(sanitize_filename("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_filename("nul"), "_nul");
        assert_eq!(sanitize_filename("bad\0name:with*chars?.pdf"), "bad_name_with_chars_.pdf");

        let huge = format!("{}.zip", "a".repeat(250));
        let sanitized = sanitize_filename(&huge);
        assert!(sanitized.len() <= 180);
        assert!(sanitized.ends_with(".zip"));
    }

    #[test]
    fn pause_and_range_resume_handles_206_and_200_fallback() {
        let mut mgr = DownloadManager::new();
        let id = mgr.start("https://example.com/os.iso", "os.iso", Some(100), None, 0);

        mgr.on_chunk(id, &[1u8; 40], 1000).unwrap();
        assert!(mgr.pause(id));
        assert_eq!(mgr.get(id).unwrap().state, DownloadState::Paused);
        assert_eq!(mgr.get(id).unwrap().resume_offset(), 40);

        // Resuming emits Range: bytes=40-
        let range = mgr.resume(id, 2000).unwrap();
        assert_eq!(range.as_deref(), Some("Range: bytes=40-"));
        assert_eq!(mgr.get(id).unwrap().state, DownloadState::Active);

        // Server responds 206 Partial Content with remaining 60 bytes
        mgr.apply_server_response(id, 206, Some(60), true).unwrap();
        assert_eq!(mgr.get(id).unwrap().bytes_received, 40);
        assert_eq!(mgr.get(id).unwrap().total_bytes, Some(100));

        // Pause again and simulate server ignoring Range with 200 OK
        assert!(mgr.pause(id));
        let range2 = mgr.resume(id, 3000).unwrap();
        assert_eq!(range2.as_deref(), Some("Range: bytes=40-"));
        mgr.apply_server_response(id, 200, Some(100), false).unwrap();
        assert_eq!(mgr.get(id).unwrap().bytes_received, 0);
        assert!(!mgr.get(id).unwrap().accepts_ranges);
    }

    #[test]
    fn ewma_speed_and_eta_estimation() {
        let mut mgr = DownloadManager::new();
        let id = mgr.start("https://example.com/file.bin", "file.bin", Some(10_000), None, 0);

        // 2,000 bytes in 1,000 ms => initial speed = 2,000 B/s, remaining = 8,000 => ETA = 4s
        mgr.on_chunk(id, &[0u8; 2000], 1000).unwrap();
        let item = mgr.get(id).unwrap();
        assert_eq!(item.speed_bps, 2000);
        assert_eq!(item.eta_seconds(), Some(4));
        assert_eq!(item.progress_permille(), Some(200));

        // Next 4,000 bytes in 1,000 ms => inst = 4,000 B/s
        // EWMA = (2000 * 3 + 4000) / 4 = 2500 B/s, remaining = 4,000 => ceil(4000/2500) = 2s
        mgr.on_chunk(id, &[0u8; 4000], 2000).unwrap();
        let item = mgr.get(id).unwrap();
        assert_eq!(item.speed_bps, 2500);
        assert_eq!(item.eta_seconds(), Some(2));
        assert_eq!(item.progress_permille(), Some(600));

        // Complete remaining 4,000 bytes
        mgr.on_chunk(id, &[0u8; 4000], 3000).unwrap();
        assert_eq!(mgr.get(id).unwrap().eta_seconds(), Some(0));
        assert_eq!(mgr.finish(id), Ok(DigestStatus::NotConfigured));
        assert_eq!(mgr.get(id).unwrap().state, DownloadState::Completed);
        assert_eq!(mgr.count_by_state(DownloadState::Completed), 1);
    }

    #[test]
    fn sha256_nist_vector_fnv1a_and_custom_verifier_hook() {
        // FIPS 180-4 test vector: SHA-256("abc")
        let expected_abc_sha256: [u8; 32] = [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea,
            0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
            0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c,
            0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
        ];

        let mut mgr = DownloadManager::new();
        let ok_id = mgr.start(
            "https://example.com/abc.txt",
            "abc.txt",
            Some(3),
            Some(ExpectedDigest::Sha256(expected_abc_sha256)),
            0,
        );
        mgr.on_chunk(ok_id, b"a", 100).unwrap();
        mgr.on_chunk(ok_id, b"bc", 200).unwrap();
        assert_eq!(mgr.finish(ok_id), Ok(DigestStatus::Verified));

        // Corrupted download fails digest verification
        let bad_id = mgr.start(
            "https://example.com/bad.txt",
            "bad.txt",
            Some(3),
            Some(ExpectedDigest::Sha256(expected_abc_sha256)),
            0,
        );
        mgr.on_chunk(bad_id, b"abd", 100).unwrap();
        assert_eq!(mgr.finish(bad_id), Err(DownloadError::DigestMismatch));
        assert_eq!(mgr.get(bad_id).unwrap().state, DownloadState::Failed);

        // FNV-1a + custom verification hook
        let mut fnv = Fnv1a64Hasher::new();
        fnv.update(b"hello world");
        let expected_fnv = fnv.finish();

        let hook_id = mgr.start(
            "https://example.com/hello.txt",
            "hello.txt",
            Some(11),
            Some(ExpectedDigest::Fnv1a64(expected_fnv)),
            0,
        );
        mgr.on_chunk(hook_id, b"hello ", 100).unwrap();
        mgr.on_chunk(hook_id, b"world", 200).unwrap();
        let res = mgr.finish_with_verifier(hook_id, |f, _s| f == expected_fnv);
        assert_eq!(res, Ok(DigestStatus::Verified));
    }

    #[test]
    fn truncated_long_names_never_form_dot_dot_before_the_extension() {
        // Found by fuzz_reader_downloads: the cut landed on a dot, giving "..bin".
        let raw = format!("{}.{}", "\u{20ac}".repeat(59), "x.bin");
        let raw = raw.replace("x.bin", ".bin");
        let clean = sanitize_filename(&format!("{}{}", "a".repeat(177), "..bin"));
        assert!(!clean.contains(".."), "{clean}");
        let clean = sanitize_filename(&format!("{}{}", "a".repeat(176), "._.bin"));
        assert!(!clean.contains(".."), "{clean}");
        let clean = sanitize_filename(&raw);
        assert!(!clean.contains("..") && clean.len() <= 180, "{clean}");
        let long_dot = format!("{}.", "b".repeat(179)) + &"c".repeat(40);
        let clean = sanitize_filename(&long_dot);
        assert!(!clean.ends_with('.') && clean.len() <= 180, "{clean}");
    }
}
