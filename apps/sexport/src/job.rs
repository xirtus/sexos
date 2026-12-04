// SPDX-License-Identifier: GPL-3.0-only
//! One graft (install or update) as steps, without any I/O: ask GitHub for the
//! release, pick the file, find its checksum, download it while hashing, check the
//! hash, unpack. main.rs moves the bytes; the host tests drive it with canned replies.
use alloc::string::String;
use alloc::vec::Vec;

use crate::library::Checked;
use crate::release::{self, Choice, Release};
use crate::verify::{self, Hash, Hasher};

/// Replies to API questions are small; anything larger is refused.
pub const API_MAX: usize = 4 << 20;
/// How many redirects one download may follow (GitHub sends one, to its file store).
pub const REDIRECTS_MAX: u8 = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Asking GitHub for the newest release.
    Release,
    /// Fetching the developer's checksum file.
    Sums,
    /// Downloading the release file.
    File,
    /// Unpacking into the game's folder (main.rs does it, then calls `unpacked`).
    Unpack,
    Done,
    Failed(String),
    Cancelled,
}

/// What main.rs should do next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Want {
    /// Fetch `url` whole (a JSON or checksum reply).
    Fetch(String),
    /// Download `url` to the job's file, a piece at a time, at most `max` bytes.
    Download { url: String, max: u64 },
    Unpack,
    Nothing,
}

#[derive(Clone, Debug)]
pub struct Job {
    pub id: String,
    pub title: String,
    pub repo: String,
    pub step: Step,
    pub release: Option<Release>,
    pub asset: Option<(usize, Choice)>,
    /// The hash the download must have, and who vouches for it.
    pub expected: Option<(Hash, Checked)>,
    pub checked: Checked,
    pub got: u64,
    pub total: u64,
    pub sha256: Option<Hash>,
    url: String,
    redirects: u8,
    hasher: Hasher,
    /// When the job started (ms since boot), for speed.
    pub started_ms: u64,
    /// For an update check: the version already grafted. The same tag again ends the
    /// job with `up_to_date` instead of downloading.
    pub installed: Option<String>,
    pub up_to_date: bool,
}

impl Job {
    pub fn new(id: &str, title: &str, repo: &str, now_ms: u64) -> Job {
        Job { id: id.into(), title: title.into(), repo: repo.into(), step: Step::Release, release: None, asset: None, expected: None,
            checked: Checked::Unchecked, got: 0, total: 0, sha256: None, url: release::latest_url(repo), redirects: 0, hasher: Hasher::new(), started_ms: now_ms, installed: None, up_to_date: false }
    }
    /// An update check for a game grafted at `version`.
    pub fn update(id: &str, title: &str, repo: &str, version: &str, now_ms: u64) -> Job {
        let mut j = Job::new(id, title, repo, now_ms);
        j.installed = Some(version.into());
        j
    }
    pub fn is_finished(&self) -> bool { matches!(self.step, Step::Done | Step::Failed(_) | Step::Cancelled) }
    pub fn asset_name(&self) -> &str { self.asset_ref().map_or("", |a| a.name.as_str()) }
    fn asset_ref(&self) -> Option<&release::Asset> { self.release.as_ref()?.assets.get(self.asset?.0) }
    pub fn version(&self) -> &str { self.release.as_ref().map_or("", |r| r.tag.as_str()) }

    pub fn want(&self) -> Want {
        match self.step {
            Step::Release | Step::Sums => Want::Fetch(self.url.clone()),
            Step::File => Want::Download { url: self.url.clone(), max: if self.total > 0 { self.total } else { 8 << 30 } },
            Step::Unpack => Want::Unpack,
            _ => Want::Nothing,
        }
    }

    pub fn fail(&mut self, why: impl Into<String>) { self.step = Step::Failed(why.into()); }
    pub fn cancel(&mut self) { if !self.is_finished() { self.step = Step::Cancelled; } }

    /// A redirect during any fetch: true if the job follows it (fetch again at `want`).
    pub fn redirect(&mut self, location: &str) -> bool {
        self.redirects += 1;
        if self.redirects > REDIRECTS_MAX { self.fail("The download went round in redirects"); return false; }
        match sex_fetch::join(&self.url, location) {
            Some(u) if u.starts_with("https://") => { self.url = u; if self.step == Step::File { self.got = 0; self.hasher = Hasher::new(); } true }
            _ => { self.fail("The download was sent somewhere that is not a secure address"); false }
        }
    }

    /// A whole reply for a [`Want::Fetch`].
    pub fn fetched(&mut self, status: u16, body: &[u8]) {
        match self.step {
            Step::Release => {
                let text = String::from_utf8_lossy(body);
                let r = match release::parse_release(&text) {
                    Ok(r) => r,
                    Err(e) => return self.fail(if status == 404 { "This project has no published release" } else if status == 403 || status == 429 { "GitHub's hourly limit for this address is used up; try again later" } else { e }),
                };
                if self.installed.as_deref() == Some(r.tag.as_str()) {
                    self.up_to_date = true;
                    self.release = Some(r);
                    self.step = Step::Done;
                    return;
                }
                let Some((i, c)) = release::pick(&r) else {
                    return self.fail(alloc::format!("Release {} has no build for this machine (no SexOS or x86-64 Linux file)", r.tag));
                };
                let a = &r.assets[i];
                self.total = a.size;
                self.asset = Some((i, c));
                if let Some(h) = a.digest { self.expected = Some((h, Checked::GitHub)); }
                let sums = if self.expected.is_none() { release::sums_for(&r, i) } else { None };
                self.redirects = 0;
                match sums {
                    Some(s) => { self.url = r.assets[s].url.clone(); self.step = Step::Sums; }
                    None => { self.url = a.url.clone(); self.step = Step::File; }
                }
                self.release = Some(r);
            }
            Step::Sums => {
                let (Some(r), Some((i, _))) = (self.release.as_ref(), self.asset) else { return self.fail("lost the release") };
                if status == 200 {
                    let single = release::sums_for(r, i).is_some_and(|s| release::sums_is_single(r, s));
                    if let Some(h) = verify::find_in_sums(&String::from_utf8_lossy(body), &r.assets[i].name, single) { self.expected = Some((h, Checked::Sums)); }
                }
                self.url = r.assets[i].url.clone();
                self.redirects = 0;
                self.step = Step::File;
            }
            _ => {}
        }
    }

    /// The download's head arrived: refuse a wrong status or a size that disagrees.
    pub fn head(&mut self, status: u16, length: Option<u64>) -> bool {
        if status != 200 { self.fail(alloc::format!("The download answered {status}")); return false; }
        if let (Some(n), true) = (length, self.total > 0) { if n != self.total { self.fail("The download is not the size the release lists"); return false; } }
        if self.total == 0 { self.total = length.unwrap_or(0); }
        true
    }

    /// Bytes of the download, in order (main.rs writes them to the file too).
    pub fn bytes(&mut self, b: &[u8]) {
        self.hasher.update(b);
        self.got += b.len() as u64;
        if self.total > 0 && self.got > self.total { self.fail("The download is larger than the release lists"); }
    }

    /// The download ended: check its size and hash.
    pub fn downloaded(&mut self) {
        if self.step != Step::File { return; }
        if self.total > 0 && self.got != self.total { return self.fail("The download ended early"); }
        let h = core::mem::take(&mut self.hasher).finish();
        self.sha256 = Some(h);
        match self.expected {
            Some((want, by)) if want == h => { self.checked = by; self.step = Step::Unpack; }
            Some(_) => self.fail("The download's SHA-256 does not match the release: it was deleted, not installed"),
            None => { self.checked = Checked::Unchecked; self.step = Step::Unpack; }
        }
    }

    pub fn unpacked(&mut self, result: Result<(), String>) {
        match result { Ok(()) => self.step = Step::Done, Err(e) => self.fail(e) }
    }

    /// `12.5 MB of 40 MB`, `Checking…`.
    pub fn words(&self) -> String {
        match &self.step {
            Step::Release => "Asking GitHub for the newest release…".into(),
            Step::Sums => "Fetching the checksum…".into(),
            Step::File if self.total > 0 => alloc::format!("{} of {}", crate::library::size(self.got), crate::library::size(self.total)),
            Step::File => alloc::format!("{} downloaded", crate::library::size(self.got)),
            Step::Unpack => "Unpacking…".into(),
            Step::Done if self.up_to_date => alloc::format!("Up to date ({})", self.version()),
            Step::Done => alloc::format!("Grafted {}", self.version()),
            Step::Failed(e) => e.clone(),
            Step::Cancelled => "Cancelled".into(),
        }
    }

    /// 0..1 while downloading, `None` when there's no measure.
    pub fn fraction(&self) -> Option<f32> {
        match self.step {
            Step::File if self.total > 0 => Some((self.got as f64 / self.total as f64) as f32),
            Step::Unpack | Step::Done => Some(1.0),
            _ => None,
        }
    }
}

/// Every job, newest first.
#[derive(Default, Debug)]
pub struct Queue { pub jobs: Vec<Job> }

impl Queue {
    /// The job being worked on: the oldest unfinished one. Jobs are listed newest
    /// first, so a graft added while another downloads waits its turn and never takes
    /// over the exchange the older one started.
    pub fn active(&self) -> Option<&Job> { self.jobs.iter().rev().find(|j| !j.is_finished()) }
    pub fn active_mut(&mut self) -> Option<&mut Job> { self.jobs.iter_mut().rev().find(|j| !j.is_finished()) }
    pub fn for_game(&self, id: &str) -> Option<&Job> { self.jobs.iter().find(|j| j.id == id) }
    pub fn busy(&self, id: &str) -> bool { self.jobs.iter().any(|j| j.id == id && !j.is_finished()) }
    pub fn add(&mut self, j: Job) { self.jobs.retain(|o| o.id != j.id || !o.is_finished()); self.jobs.insert(0, j); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_graft_waits_for_the_active_one() {
        let mut q = Queue { jobs: Vec::new() };
        q.add(Job::new("first", "First", "o/first", 0));
        assert_eq!(q.active().map(|j| j.id.as_str()), Some("first"));
        q.add(Job::new("second", "Second", "o/second", 0));
        assert_eq!(q.jobs[0].id, "second", "newest is listed first");
        assert_eq!(q.active().map(|j| j.id.as_str()), Some("first"), "the older job keeps its exchange");
        q.active_mut().unwrap().cancel();
        assert_eq!(q.active().map(|j| j.id.as_str()), Some("second"));
    }
    fn release_json(digest: Option<&str>, sums: bool) -> String {
        let d = digest.map(|d| alloc::format!(",\"digest\":\"sha256:{d}\"")).unwrap_or_default();
        let s = if sums { ",{\"name\":\"SHA256SUMS\",\"size\":100,\"browser_download_url\":\"https://github.com/o/g/releases/download/v1/SHA256SUMS\"}" } else { "" };
        alloc::format!(r#"{{"tag_name":"v1","assets":[{{"name":"G-Windows.zip","size":3,"browser_download_url":"https://x/w"}},
            {{"name":"G-Linux-X64.zip","size":3,"browser_download_url":"https://github.com/o/g/releases/download/v1/G-Linux-X64.zip"{d}}}{s}]}}"#)
    }
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn a_github_digest_vouches_for_the_download() {
        let mut j = Job::new("g", "G", "o/g", 0);
        assert_eq!(j.want(), Want::Fetch("https://api.github.com/repos/o/g/releases/latest".into()));
        j.fetched(200, release_json(Some(ABC), true).as_bytes());
        assert_eq!(j.step, Step::File);
        assert_eq!(j.asset_name(), "G-Linux-X64.zip");
        assert!(j.redirect("https://objects.githubusercontent.com/abc?sig=1"));
        assert!(matches!(j.want(), Want::Download { ref url, max: 3 } if url.starts_with("https://objects.")));
        assert!(j.head(200, Some(3)));
        j.bytes(b"a"); j.bytes(b"bc");
        j.downloaded();
        assert_eq!((j.step.clone(), j.checked), (Step::Unpack, Checked::GitHub));
        j.unpacked(Ok(()));
        assert_eq!(j.words(), "Grafted v1");
    }

    #[test]
    fn a_checksum_file_vouches_when_github_lists_none() {
        let mut j = Job::new("g", "G", "o/g", 0);
        j.fetched(200, release_json(None, true).as_bytes());
        assert_eq!(j.step, Step::Sums);
        j.fetched(200, alloc::format!("{ABC}  G-Linux-X64.zip\n").as_bytes());
        assert_eq!(j.step, Step::File);
        j.head(200, None); j.bytes(b"abc"); j.downloaded();
        assert_eq!(j.checked, Checked::Sums);
    }

    #[test]
    fn a_wrong_hash_or_size_fails() {
        let mut j = Job::new("g", "G", "o/g", 0);
        j.fetched(200, release_json(Some(ABC), false).as_bytes());
        j.head(200, Some(3)); j.bytes(b"abd"); j.downloaded();
        assert!(matches!(j.step, Step::Failed(ref e) if e.contains("does not match")));
        let mut j = Job::new("g", "G", "o/g", 0);
        j.fetched(200, release_json(None, false).as_bytes());
        assert!(!j.head(200, Some(99)));
        let mut j = Job::new("g", "G", "o/g", 0);
        j.fetched(200, release_json(None, false).as_bytes());
        j.head(200, Some(3)); j.bytes(b"ab"); j.downloaded();
        assert_eq!(j.step, Step::Failed("The download ended early".into()));
        // No checksum at all: it installs, marked unchecked.
        let mut j = Job::new("g", "G", "o/g", 0);
        j.fetched(200, release_json(None, false).as_bytes());
        j.head(200, Some(3)); j.bytes(b"xyz"); j.downloaded();
        assert_eq!((j.step.clone(), j.checked), (Step::Unpack, Checked::Unchecked));
    }

    #[test]
    fn an_update_check_stops_when_the_tag_is_the_same() {
        let mut j = Job::update("g", "G", "o/g", "v1", 0);
        j.fetched(200, release_json(Some(ABC), false).as_bytes());
        assert_eq!((j.step.clone(), j.up_to_date, j.words()), (Step::Done, true, "Up to date (v1)".into()));
        let mut j = Job::update("g", "G", "o/g", "v0", 0);
        j.fetched(200, release_json(Some(ABC), false).as_bytes());
        assert_eq!(j.step, Step::File);
    }

    #[test]
    fn refuses_insecure_redirects_and_loops() {
        let mut j = Job::new("g", "G", "o/g", 0);
        assert!(!j.redirect("http://evil/x"));
        let mut j = Job::new("g", "G", "o/g", 0);
        for _ in 0..REDIRECTS_MAX { assert!(j.redirect("/again")); }
        assert!(!j.redirect("/again"));
        let mut j = Job::new("g", "G", "o/g", 0);
        j.fetched(404, br#"{"message":"Not Found"}"#);
        assert_eq!(j.step, Step::Failed("This project has no published release".into()));
    }
}
