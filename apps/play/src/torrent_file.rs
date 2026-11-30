// SPDX-License-Identifier: GPL-3.0-only
//! Swingers authorizes individual verified byte intervals within its granted directory.
extern crate alloc;
use alloc::{string::String, vec::Vec};

pub struct TorrentFile {
    pub ready_url: String,
    directory: Vec<u8>,
    pub path: Vec<u8>,
    first: u64,
    end: u64,
}

impl TorrentFile {
    pub fn new(directory: &[u8], url: &str) -> Option<Self> {
        let hash = directory.strip_prefix(b"@/data/brootlite/swarm-")?;
        if hash.len() != 40 || !hash.iter().all(u8::is_ascii_hexdigit) { return None; }
        let port = url.strip_prefix("http://127.0.0.1:")?.strip_suffix("/stream")?;
        if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().ok()? == 0 { return None; }
        Some(Self { ready_url: alloc::format!("http://127.0.0.1:{port}/ready"), directory: directory.to_vec(),
            path: Vec::new(), first: 0, end: 0 })
    }

    /// The start is implicit in the GET range. Pin the selected path and total across seeks.
    pub fn accept(&mut self, body: &[u8], at: u64, expected: Option<u64>, max_path: usize) -> Option<u64> {
        let mut fields = core::str::from_utf8(body).ok()?.splitn(3, '\n');
        let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse::<u64>().ok()).flatten();
        let total = number(fields.next()?)?;
        let end = number(fields.next()?)?;
        let relative = fields.next()?;
        if expected.is_some_and(|n| n != total) || end <= at || end > total ||
            relative.chars().any(|c| c.is_control() || c == '\\') ||
            relative.split('/').any(|part| matches!(part, "" | "." | "..")) ||
            self.directory.len() + 1 + relative.len() > max_path { return None; }
        if self.path.is_empty() {
            self.path.extend_from_slice(&self.directory);
            self.path.push(b'/');
            self.path.extend_from_slice(relative.as_bytes());
        } else if &self.path[self.directory.len() + 1..] != relative.as_bytes() { return None; }
        self.first = at;
        self.end = end;
        Some(total)
    }

    pub fn available(&self, at: u64) -> u64 {
        if at < self.first { return 0; }
        self.end.saturating_sub(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const DIR: &[u8] = b"@/data/brootlite/swarm-0123456789abcdef0123456789abcdef01234567";
    const URL: &str = "http://127.0.0.1:8991/stream";

    #[test]
    fn scope_and_ranges() {
        let mut file = TorrentFile::new(DIR, URL).unwrap();
        assert_eq!(file.accept(b"200\n84\nseason/one two.mkv", 32, None, 1024), Some(200));
        assert_eq!((file.available(31),file.available(32),file.available(80),file.available(84)),(0,52,4,0));
        assert_eq!(file.accept(b"200\n200\nseason/another.mkv", 84, Some(200), 1024), None);
        assert_eq!(file.accept(b"201\n200\nseason/one two.mkv", 84, Some(200), 1024), None);
        assert_eq!(file.accept(b"200\n200\nseason/one two.mkv", 84, Some(200), 1024), Some(200));
        for url in ["https://127.0.0.1:80/stream","http://127.0.0.1:1@evil/stream","http://127.0.0.1:80/stream?q","http://localhost:80/stream"] {
            assert!(TorrentFile::new(DIR,url).is_none());
        }
        assert!(TorrentFile::new(b"@/data/brootlite", URL).is_none());
    }

    #[test]
    fn rejects_invalid_receipts() {
        for body in ["9\n10\nx", "9\n1\nx", "9\n9\n/x", "9\n9\n../x", "9\n9\nx/./y", "9\n9\nx\ny", "9\n9\nx\\y", "9\n9\nx//y"] {
            let mut file = TorrentFile::new(DIR,URL).unwrap();
            assert_eq!(file.accept(body.as_bytes(),1,None,1024),None);
            assert!(file.path.is_empty());
        }
    }
}
