// SPDX-License-Identifier: GPL-3.0-only
//! Qlue for the model: the `qlue` and `qlue_write` tools run a line of SexOS's shell
//! (crates/spindle-shell, the engine Spindle runs) inside the chat's folder, with
//! capability limits the shell can't get around:
//!
//! - The folder is `/`: every path stays inside it, and links are not followed out.
//! - `qlue` only reads; `qlue_write` (asked first) may change files, and Vegavis keeps
//!   each file's before-state so "Undo changes" puts it back. Files it couldn't put back
//!   (binary or bigger than a checkpoint holds) are not changed at all.
//! - Programs don't run: only Qlue's built-in commands.
use spindle_shell::{DirEntry, Engine, EntryKind, ExternalResult, Host};

/// The most of a command's output the model gets back.
const MAX_OUTPUT: usize = 24_000;
/// How wide tables are drawn for the model.
const COLS: usize = 120;

/// A file's state before a command changed it: its text, or None when it didn't exist.
pub type Before = (String, Option<String>);

pub struct Confined {
    root: String,
    cwd: String,
    writable: bool,
    /// Before-states of what was changed, in order (first change of each path only).
    pub before: Vec<Before>,
}

impl Confined {
    pub fn new(root: &str, writable: bool) -> Confined {
        Confined { root: root.trim_end_matches('/').to_string(), cwd: "/".into(), writable, before: Vec::new() }
    }

    /// The real path of an absolute shell path, refusing links on the way.
    fn real(&self, path: &str) -> Result<String, String> {
        let mut at = std::path::PathBuf::from(&self.root);
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if part == ".." { return Err(format!("{path} leaves the folder")); }
            at.push(part);
            if std::fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(format!("{path} goes through a link; Qlue stays inside the folder"));
            }
        }
        Ok(at.to_string_lossy().into_owned())
    }

    fn check_write(&self) -> Result<(), String> {
        if self.writable { Ok(()) } else { Err("read-only here; use qlue_write to change files".into()) }
    }

    /// Keeps `real`'s before-state (text, or absent) unless it was kept already;
    /// refuses files that couldn't be put back.
    fn keep(&mut self, real: &str) -> Result<(), String> {
        if self.before.iter().any(|(p, _)| p == real) { return Ok(()); }
        let text = match std::fs::read(real) {
            Err(_) => None,
            Ok(b) if b.len() > vegavis_core::checkpoint::MAX_FILE => return Err(format!("{} is too big to roll back, so Vegavis won't change it", short(real))),
            Ok(b) => Some(String::from_utf8(b).map_err(|_| format!("{} isn't text and couldn't be rolled back, so Vegavis won't change it", short(real)))?),
        };
        self.before.push((real.into(), text));
        Ok(())
    }

    /// Keeps every file under `real` (for a recursive remove or a folder move).
    fn keep_tree(&mut self, real: &str) -> Result<(), String> {
        let m = std::fs::symlink_metadata(real).map_err(|e| e.to_string())?;
        if !m.is_dir() { return self.keep(real); }
        for e in std::fs::read_dir(real).map_err(|e| e.to_string())?.flatten() {
            self.keep_tree(&e.path().to_string_lossy())?;
        }
        Ok(())
    }
}

fn short(p: &str) -> &str { p.rsplit('/').next().unwrap_or(p) }

fn entry(name: &str, m: &std::fs::Metadata) -> DirEntry {
    let kind = if m.file_type().is_symlink() { EntryKind::Link } else if m.is_dir() { EntryKind::Dir } else if m.is_file() { EntryKind::File } else { EntryKind::Other };
    let modified = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
    DirEntry { name: name.into(), kind, size: m.len(), modified }
}

impl Host for Confined {
    fn cwd(&self) -> String { self.cwd.clone() }
    fn set_cwd(&mut self, path: &str) -> Result<(), String> {
        let r = self.real(path)?;
        if !std::fs::metadata(&r).is_ok_and(|m| m.is_dir()) { return Err(format!("{path} isn't a folder")); }
        self.cwd = path.into();
        Ok(())
    }
    fn list_dir(&self, path: &str) -> Result<Vec<DirEntry>, String> {
        let r = self.real(path)?;
        let mut out: Vec<DirEntry> = std::fs::read_dir(&r).map_err(|e| format!("{path}: {e}"))?.flatten()
            .filter_map(|e| e.metadata().ok().map(|m| entry(&e.file_name().to_string_lossy(), &m))).collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }
    fn stat(&self, path: &str) -> Result<DirEntry, String> {
        let r = self.real(path)?;
        let m = std::fs::symlink_metadata(&r).map_err(|e| format!("{path}: {e}"))?;
        Ok(entry(short(path), &m))
    }
    fn read_file(&self, path: &str) -> Result<Vec<u8>, String> {
        let r = self.real(path)?;
        if std::fs::metadata(&r).map_err(|e| format!("{path}: {e}"))?.len() > 8 << 20 { return Err(format!("{path} is over 8 MB")); }
        std::fs::read(&r).map_err(|e| format!("{path}: {e}"))
    }
    fn write_file(&mut self, path: &str, data: &[u8], append: bool) -> Result<(), String> {
        self.check_write()?;
        let r = self.real(path)?;
        self.keep(&r)?;
        if append {
            use std::io::Write;
            std::fs::OpenOptions::new().create(true).append(true).open(&r).and_then(|mut f| f.write_all(data)).map_err(|e| format!("{path}: {e}"))
        } else {
            std::fs::write(&r, data).map_err(|e| format!("{path}: {e}"))
        }
    }
    fn make_dir(&mut self, path: &str) -> Result<(), String> {
        self.check_write()?;
        std::fs::create_dir_all(self.real(path)?).map_err(|e| format!("{path}: {e}"))
    }
    fn remove(&mut self, path: &str, recursive: bool) -> Result<(), String> {
        self.check_write()?;
        let r = self.real(path)?;
        if r == self.root { return Err("Vegavis won't remove the whole folder".into()); }
        self.keep_tree(&r)?;
        let dir = std::fs::symlink_metadata(&r).is_ok_and(|m| m.is_dir());
        match (dir, recursive) {
            (true, true) => std::fs::remove_dir_all(&r),
            (true, false) => std::fs::remove_dir(&r),
            _ => std::fs::remove_file(&r),
        }.map_err(|e| format!("{path}: {e}"))
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        self.check_write()?;
        let (a, b) = (self.real(from)?, self.real(to)?);
        self.keep_tree(&a)?;
        if std::fs::metadata(&b).is_ok() { self.keep_tree(&b)?; } else { self.keep(&b)?; }
        std::fs::rename(&a, &b).map_err(|e| format!("{from}: {e}"))
    }
    fn now(&self) -> i64 { crate::platform::now() as i64 }
    fn is_external(&self, _: &str) -> bool { false }
}

/// Runs `line` and answers what the model sees, and the before-states of what changed.
pub fn run(root: &str, line: &str, writable: bool) -> (String, Vec<Before>) {
    if let Err(e) = std::fs::create_dir_all(root) { return (format!("Can't open the folder: {e}"), Vec::new()); }
    let mut host = Confined::new(root, writable);
    let mut engine = Engine::new();
    engine.color = false;
    let out = engine.run_sync(line, &mut host, COLS, &mut |_, r| ExternalResult { output: format!("{}: programs don't run from Vegavis\n", r.name).into_bytes(), exit_code: 127 });
    let mut text = out.text;
    if text.trim().is_empty() { text = if out.error.is_some() { "The command failed.".into() } else { "Done (no output).".into() }; }
    if text.len() > MAX_OUTPUT {
        let mut cut = MAX_OUTPUT;
        while !text.is_char_boundary(cut) { cut -= 1; }
        text = format!("{}\n... ({} more bytes)", &text[..cut], text.len() - cut);
    }
    (text, host.before)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_writes_and_stays_inside() {
        let dir = std::env::temp_dir().join(format!("vegavis-qlue-{}", std::process::id()));
        let root = dir.to_string_lossy().into_owned();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("notes")).unwrap();
        std::fs::write(dir.join("notes/a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(dir.join("big.bin"), [0u8, 159, 146, 150]).unwrap();

        let (out, before) = run(&root, "ls notes | get name", false);
        assert!(out.contains("a.txt") && before.is_empty(), "{out}");
        let (out, _) = run(&root, "open notes/a.txt | lines | length", false);
        assert!(out.contains('2'), "{out}");
        // Read-only refuses writes, and nothing leaves the folder.
        let (out, _) = run(&root, "\"x\" | save new.txt", false);
        assert!(out.contains("qlue_write") && !dir.join("new.txt").exists(), "{out}");
        let (out, _) = run(&root, "open ../../etc/passwd", false);
        assert!(!out.contains("root:"), "{out}");
        // Programs don't run.
        let (out, _) = run(&root, "^rm -rf /", true);
        assert!(dir.join("notes/a.txt").exists(), "{out}");

        // Writes keep before-states for undo; binary files are refused.
        let (out, before) = run(&root, "\"hello\" | save notes/b.txt; rm notes/a.txt", true);
        assert!(dir.join("notes/b.txt").exists() && !dir.join("notes/a.txt").exists(), "{out}");
        let paths: Vec<(&str, Option<&str>)> = before.iter().map(|(p, t)| (short(p), t.as_deref())).collect();
        assert_eq!(paths, vec![("b.txt", None), ("a.txt", Some("one\ntwo\n"))]);
        let (out, _) = run(&root, "rm big.bin", true);
        assert!(dir.join("big.bin").exists() && out.contains("isn't text"), "{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
