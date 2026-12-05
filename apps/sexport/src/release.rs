// SPDX-License-Identifier: GPL-3.0-only
//! GitHub releases: what a port's developer published, and which file is the one for
//! this machine. A build made for SexOS wins; otherwise the x86-64 Linux build, which
//! runs once Crossdress carries games (a later stage). Sources, symbols, signatures,
//! other systems and other CPUs are never picked.
use alloc::string::String;
use alloc::vec::Vec;

use crate::json::{self, Value};
use crate::verify::{self, Hash};

#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    /// Where the file downloads from (`browser_download_url`).
    pub url: String,
    /// The SHA-256 GitHub computed when the file was uploaded, when it lists one.
    pub digest: Option<Hash>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub tag: String,
    pub name: String,
    /// `2026-05-01T12:00:00Z`.
    pub published: String,
    pub prerelease: bool,
    pub draft: bool,
    /// The release notes (Markdown).
    pub notes: String,
    pub assets: Vec<Asset>,
}

/// The API address of a repository's newest release.
pub fn latest_url(repo: &str) -> String { alloc::format!("https://api.github.com/repos/{repo}/releases/latest") }
/// The API address of a repository's releases, newest first.
pub fn list_url(repo: &str) -> String { alloc::format!("https://api.github.com/repos/{repo}/releases?per_page=10") }

/// `owner/name`, from that or from a github.com address.
pub fn repo_of(text: &str) -> Option<String> {
    let t = text.trim().trim_end_matches('/').trim_end_matches(".git");
    let t = t.strip_prefix("https://").or_else(|| t.strip_prefix("http://")).unwrap_or(t);
    let t = t.strip_prefix("www.").unwrap_or(t);
    let t = t.strip_prefix("github.com/").unwrap_or(t);
    let mut parts = t.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    let ok = |s: &str| !s.is_empty() && s.len() <= 100 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) && s != "." && s != "..";
    (ok(owner) && ok(name)).then(|| alloc::format!("{owner}/{name}"))
}

fn release_of(v: &Value) -> Option<Release> {
    let tag = v.text("tag_name");
    if tag.is_empty() { return None; }
    let assets = v.get("assets").map(Value::arr).unwrap_or(&[]).iter().filter_map(|a| {
        let name = a.text("name");
        let url = a.text("browser_download_url");
        if name.is_empty() || !url.starts_with("https://") { return None; }
        Some(Asset { name: name.into(), size: a.get("size").and_then(Value::u64).unwrap_or(0), url: url.into(), digest: verify::parse_digest(a.text("digest")) })
    }).collect();
    Some(Release {
        tag: tag.into(), name: v.text("name").into(), published: v.text("published_at").into(),
        prerelease: v.get("prerelease").and_then(Value::bool).unwrap_or(false),
        draft: v.get("draft").and_then(Value::bool).unwrap_or(false),
        notes: v.text("body").into(), assets,
    })
}

/// One release (`/releases/latest`).
pub fn parse_release(text: &str) -> Result<Release, &'static str> {
    let v = json::parse(text).map_err(|e| e.what)?;
    if let Some(m) = v.get("message").and_then(Value::str) { if v.get("tag_name").is_none() { return Err(if m.contains("rate limit") { "GitHub's hourly limit for this address is used up; try again later" } else if m == "Not Found" { "This project has no published release" } else { "GitHub refused the request" }); } }
    release_of(&v).ok_or("Not a release")
}

/// A release list (`/releases`), drafts left out.
pub fn parse_releases(text: &str) -> Result<Vec<Release>, &'static str> {
    let v = json::parse(text).map_err(|e| e.what)?;
    Ok(v.arr().iter().filter_map(release_of).filter(|r| !r.draft).collect())
}

/// Who the build is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Build { SexOs, Linux }

/// How the file is packed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Packing { Zip, TarGz, TarXz, TarZst, SevenZ, AppImage, Plain }

impl Packing {
    pub fn is_archive(self) -> bool { !matches!(self, Packing::AppImage | Packing::Plain) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice { pub build: Build, pub packing: Packing, pub score: i32 }

fn has(name: &str, words: &[&str]) -> bool { words.iter().any(|w| name.contains(w)) }
/// The name's words: split at `-`, `_`, `.`, space and `+`.
fn word(name: &str, words: &[&str]) -> bool { name.split(['-', '_', '.', ' ', '+', '(', ')']).any(|t| words.contains(&t)) }

/// What `name` is, or `None` if it isn't something this machine can use.
pub fn classify(name: &str) -> Option<Choice> {
    let n = name.to_ascii_lowercase();
    if has(&n, &[".sig", ".asc", ".sha256", ".sha512", ".md5", "sha256sum", "checksum", "sums.txt", ".pdb", ".dbg", ".deb", ".rpm", ".flatpak", ".snap", ".pkg", ".json", ".txt", ".md"]) { return None; }
    if word(&n, &["src", "source", "sources", "debug", "symbols", "dbg"]) { return None; }
    if word(&n, &["aarch64", "arm64", "armhf", "armv7", "arm", "riscv64", "i686", "i386", "x32", "win32", "ppc", "ppc64le"]) { return None; }
    let sexos = word(&n, &["sexos"]);
    if !sexos && (word(&n, &["windows", "win", "win64", "macos", "mac", "osx", "darwin", "apple", "ios", "android", "switch", "wiiu", "vita", "3ds", "web", "wasm", "universal"])
        || has(&n, &[".exe", ".msi", ".dmg", ".apk"])) { return None; }
    let packing = if n.ends_with(".zip") { Packing::Zip }
        else if n.ends_with(".tar.gz") || n.ends_with(".tgz") { Packing::TarGz }
        else if n.ends_with(".tar.xz") || n.ends_with(".txz") { Packing::TarXz }
        else if n.ends_with(".tar.zst") || n.ends_with(".tzst") { Packing::TarZst }
        else if n.ends_with(".7z") { Packing::SevenZ }
        else if n.ends_with(".appimage") { Packing::AppImage }
        else if !n.contains('.') || n.ends_with(".elf") || n.ends_with(".x86_64") { Packing::Plain }
        else { return None };
    let linux = word(&n, &["linux", "linux64", "appimage", "ubuntu", "steamdeck", "deck"]);
    let build = if sexos { Build::SexOs } else if linux { Build::Linux } else { return None };
    let mut score = if build == Build::SexOs { 100 } else { 50 };
    score += match packing { Packing::Zip | Packing::TarZst | Packing::TarXz | Packing::TarGz => 10, Packing::SevenZ => 8, Packing::AppImage => 4, Packing::Plain => 2 };
    if has(&n, &["x86_64", "x86-64", "x64", "amd64"]) { score += 3; }
    // A general build beats one tuned for a single device.
    if word(&n, &["steamdeck", "deck"]) { score -= 5; }
    Some(Choice { build, packing, score })
}

/// The best file of `r` for this machine: its index and what it is.
pub fn pick(r: &Release) -> Option<(usize, Choice)> {
    r.assets.iter().enumerate().filter_map(|(i, a)| classify(&a.name).map(|c| (i, c))).max_by_key(|(i, c)| (c.score, -(*i as i32)))
}

/// The release's checksum file that may vouch for `asset`: `ASSET.sha256` first,
/// then a shared `SHA256SUMS`-like list.
pub fn sums_for(r: &Release, asset: usize) -> Option<usize> {
    let name = r.assets.get(asset)?.name.to_ascii_lowercase();
    let own = r.assets.iter().position(|a| { let n = a.name.to_ascii_lowercase(); n == alloc::format!("{name}.sha256") || n == alloc::format!("{name}.sha256sum") });
    own.or_else(|| r.assets.iter().position(|a| {
        let n = a.name.to_ascii_lowercase();
        n.contains("sha256") && !n.contains("sha256.") && a.size < 1 << 20 || n == "checksums.txt" || n == "sums.txt"
    }))
}

/// Whether the checksum file at `sums` holds one bare hash for `asset` alone.
pub fn sums_is_single(r: &Release, sums: usize) -> bool { r.assets.get(sums).is_some_and(|a| a.name.to_ascii_lowercase().ends_with(".sha256") || a.name.to_ascii_lowercase().ends_with(".sha256sum")) }

#[cfg(test)]
mod tests {
    use super::*;
    fn rel(names: &[&str]) -> Release {
        Release { tag: "v1".into(), name: "".into(), published: "".into(), prerelease: false, draft: false, notes: "".into(),
            assets: names.iter().map(|n| Asset { name: (*n).into(), size: 10, url: alloc::format!("https://x/{n}"), digest: None }).collect() }
    }
    #[test]
    fn picks_sexos_then_linux_x86_64() {
        let r = rel(&["Game-Windows.zip", "Game-Linux-ARM64.zip", "Game-Linux-X64.zip", "Game-macOS.dmg", "Source.tar.gz", "Game.AppImage"]);
        assert_eq!(r.assets[pick(&r).unwrap().0].name, "Game-Linux-X64.zip");
        let r = rel(&["Game-Linux-X64.zip", "game-sexos-x86_64.tar.zst"]);
        let (i, c) = pick(&r).unwrap();
        assert_eq!((r.assets[i].name.as_str(), c.build, c.packing), ("game-sexos-x86_64.tar.zst", Build::SexOs, Packing::TarZst));
        let r = rel(&["UnleashedRecomp-Flatpak.flatpak", "UnleashedRecomp-Windows.zip"]);
        assert!(pick(&r).is_none());
        let r = rel(&["Game.AppImage", "Game-SteamDeck.AppImage"]);
        assert_eq!(r.assets[pick(&r).unwrap().0].name, "Game.AppImage");
    }
    #[test]
    fn finds_checksum_files() {
        let r = rel(&["Game-Linux.zip", "Game-Linux.zip.sha256", "SHA256SUMS"]);
        assert_eq!(sums_for(&r, 0), Some(1));
        assert!(sums_is_single(&r, 1));
        let r = rel(&["Game-Linux.zip", "SHA256SUMS.txt"]);
        assert_eq!(sums_for(&r, 0), Some(1));
        assert!(!sums_is_single(&r, 1));
        assert_eq!(sums_for(&rel(&["Game-Linux.zip"]), 0), None);
    }
    #[test]
    fn reads_github_replies() {
        let text = r#"{"tag_name":"v1.2.0","name":"Big update","published_at":"2026-05-01T10:00:00Z","prerelease":false,"body":"Notes","assets":[
            {"name":"Game-Linux-X64.zip","size":1234,"browser_download_url":"https://github.com/o/g/releases/download/v1.2.0/Game-Linux-X64.zip",
             "digest":"sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"},
            {"name":"bad","size":1,"browser_download_url":"http://insecure"}]}"#;
        let r = parse_release(text).unwrap();
        assert_eq!((r.tag.as_str(), r.assets.len(), r.assets[0].size), ("v1.2.0", 1, 1234));
        assert_eq!(r.assets[0].digest, Some(crate::verify::sha256(b"abc")));
        assert_eq!(parse_release(r#"{"message":"Not Found"}"#).unwrap_err(), "This project has no published release");
        let list = parse_releases(&alloc::format!("[{text},{{\"tag_name\":\"v0\",\"draft\":true}}]")).unwrap();
        assert_eq!(list.len(), 1);
    }
    #[test]
    fn reads_repository_names() {
        assert_eq!(repo_of("https://github.com/Zelda64Recomp/Zelda64Recomp/").as_deref(), Some("Zelda64Recomp/Zelda64Recomp"));
        assert_eq!(repo_of("hedge-dev/UnleashedRecomp").as_deref(), Some("hedge-dev/UnleashedRecomp"));
        assert_eq!(repo_of("github.com/a/b.git").as_deref(), Some("a/b"));
        assert_eq!(repo_of("../etc"), None);
        assert_eq!(repo_of("a b/c"), None);
    }
}
