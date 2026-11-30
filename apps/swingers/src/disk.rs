// SPDX-License-Identifier: GPL-3.0-only
//! The files of a torrent: runs the engine's `DiskOp`s in order. Bytes of deselected
//! files that share a piece with wanted ones go to a part file in `.swingers/`, never into
//! the deselected file itself.
use sex_torrent::storage::{DiskOp, TorrentLayout};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Lists the files under `path` (sorted) with their paths relative to it.
pub fn walk(path: &Path, rel: &mut Vec<String>, out: &mut Vec<(Vec<String>, u64)>) {
    if path.is_file() {
        out.push((rel.clone(), path.metadata().map(|m| m.len()).unwrap_or(0)));
        return;
    }
    let Ok(rd) = std::fs::read_dir(path) else { return };
    let mut names: Vec<String> = rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    for n in names {
        rel.push(n.clone());
        walk(&path.join(&n), rel, out);
        rel.pop();
    }
}

/// A read finished: the request id, where it goes in the requested range, the bytes.
pub struct ReadDone { pub id: u64, pub at: u32, pub data: Result<Vec<u8>, ()> }

struct OpenFile { file: File, writable: bool }

pub struct Disk {
    pub root: PathBuf,
    layout: TorrentLayout,
    part: PathBuf,
    open: HashMap<usize, OpenFile>,
    part_file: Option<File>,
}

impl Disk {
    pub fn new(root: &Path, layout: TorrentLayout, hash_hex: &str) -> Disk {
        let part = root.join(".swingers").join(format!("{hash_hex}.parts"));
        Disk { root: root.to_path_buf(), layout, part, open: HashMap::new(), part_file: None }
    }

    pub fn path_of(&self, file: usize) -> Option<PathBuf> {
        let f = self.layout.files.get(file)?;
        Some(f.path.iter().fold(self.root.clone(), |p, c| p.join(c)))
    }

    pub fn layout(&self) -> &TorrentLayout { &self.layout }

    fn file(&mut self, file: usize, create: bool) -> std::io::Result<&mut File> {
        if !self.open.get(&file).is_some_and(|f| !create || f.writable) {
            let path = self.path_of(file).ok_or(std::io::ErrorKind::NotFound)?;
            if create { if let Some(d) = path.parent() { std::fs::create_dir_all(d)?; } }
            let f = OpenOptions::new().read(true).write(create).create(create).truncate(false).open(&path)?;
            if self.open.len() > 64 { self.open.clear(); }
            self.open.insert(file, OpenFile { file: f, writable: create });
        }
        Ok(&mut self.open.get_mut(&file).expect("just opened").file)
    }

    fn part(&mut self) -> std::io::Result<&mut File> {
        if self.part_file.is_none() {
            if let Some(d) = self.part.parent() { std::fs::create_dir_all(d)?; }
            self.part_file = Some(OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&self.part)?);
        }
        Ok(self.part_file.as_mut().expect("just opened"))
    }

    fn part_pos(&self, piece: u32, offset: u32) -> u64 { piece as u64 * self.layout.piece_length as u64 + offset as u64 }

    fn read_at(f: &mut File, at: u64, len: u32) -> std::io::Result<Vec<u8>> {
        f.seek(SeekFrom::Start(at))?;
        let mut buf = vec![0u8; len as usize];
        let mut got = 0;
        while got < buf.len() {
            let n = f.read(&mut buf[got..])?;
            if n == 0 { return Err(std::io::ErrorKind::UnexpectedEof.into()); }
            got += n;
        }
        Ok(buf)
    }

    /// Runs one operation. A read's answer comes back for the engine; a failed write is
    /// an `Err`, which stops the torrent with an error.
    pub fn run(&mut self, op: DiskOp) -> Result<Option<ReadDone>, String> {
        let w = |e: std::io::Error| e.to_string();
        match op {
            DiskOp::Write { file, offset, data } => {
                let f = self.file(file, true).map_err(w)?;
                f.seek(SeekFrom::Start(offset)).map_err(w)?;
                f.write_all(&data).map_err(w)?;
            }
            DiskOp::WritePart { piece, offset, data } => {
                let at = self.part_pos(piece, offset);
                let f = self.part().map_err(w)?;
                f.seek(SeekFrom::Start(at)).map_err(w)?;
                f.write_all(&data).map_err(w)?;
            }
            DiskOp::Read { id, file, offset, len, at } => {
                let data = self.file(file, false).and_then(|f| Self::read_at(f, offset, len)).map_err(|_| ());
                return Ok(Some(ReadDone { id, at, data }));
            }
            DiskOp::ReadPart { id, piece, offset, len, at } => {
                let pos = self.part_pos(piece, offset);
                let data = self.part().and_then(|f| Self::read_at(f, pos, len)).map_err(|_| ());
                return Ok(Some(ReadDone { id, at, data }));
            }
            DiskOp::Preallocate { file, len } => {
                let f = self.file(file, true).map_err(w)?;
                if len > 0 && f.metadata().map(|m| m.len() < len).unwrap_or(true) { f.set_len(len).map_err(w)?; }
            }
            DiskOp::PromotePart { piece, part_offset, file, file_offset, len } => {
                let pos = self.part_pos(piece, part_offset);
                let data = self.part().and_then(|f| Self::read_at(f, pos, len)).map_err(w)?;
                let f = self.file(file, true).map_err(w)?;
                f.seek(SeekFrom::Start(file_offset)).map_err(w)?;
                f.write_all(&data).map_err(w)?;
            }
            DiskOp::DiscardPart { .. } => {}
        }
        Ok(None)
    }

    /// Reads `len` bytes from `file` starting at `offset` (used by `swingers stream`).
    pub fn read_file_range(&mut self, file: usize, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
        if len == 0 { return Ok(Vec::new()); }
        let f = self.file(file, false)?;
        Self::read_at(f, offset, len as u32)
    }

    /// Only reuse pieces wholly backed by the selected file. Boundary pieces
    /// spanning a deselected file may instead belong partly in the part store.
    pub fn existing_piece(&mut self, file: usize, piece: u32) -> Option<Vec<u8>> {
        let size = self.layout.piece_size(piece);
        let slices = self.layout.map(piece, 0, size);
        let [slice] = slices.as_slice() else { return None };
        if slice.file != file || slice.len != size { return None; }
        self.read_file_range(file, slice.file_offset, size as usize).ok()
    }

    /// Flushes and closes every open file (before hashing them for the record).
    pub fn close(&mut self) {
        for f in self.open.values_mut() { if f.writable { let _ = f.file.flush(); } }
        self.open.clear();
        self.part_file = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_an_existing_file_then_writing_a_piece_preserves_other_bytes() {
        let root = std::env::temp_dir().join(format!("swingers-reopen-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("clip.mp4"), b"12345678").unwrap();
        let layout = TorrentLayout::single("clip.mp4", 8, 4).unwrap();
        let mut first = Disk::new(&root, layout.clone(), "sample");
        let mut second = Disk::new(&root, layout, "sample");
        assert_eq!(first.read_file_range(0, 0, 4).unwrap(), b"1234");
        assert_eq!(second.read_file_range(0, 0, 4).unwrap(), b"1234");
        second.run(DiskOp::Write { file: 0, offset: 4, data: b"abcd".to_vec() }).unwrap();
        assert_eq!(first.read_file_range(0, 0, 8).unwrap(), b"1234abcd");
        first.close();
        second.close();
        std::fs::remove_file(root.join("clip.mp4")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
