// SPDX-License-Identifier: GPL-3.0-only
//! Loom Smart Tag Index: fast multi-tag file index and boolean smart-folder query engine.
//!
//! Provides:
//! - Color-coded tags ([`TagColor`], [`TagDef`])
//! - Bidirectional inverted maps (`tag -> files` and `file -> tags`) on [`TagIndex`]
//! - Boolean smart-folder query engine ([`TagQuery`]) supporting `HasTag`, `NotTag`,
//!   `And`, `Or`, `ExtIs`, `SizeBetween`, and `ModifiedAfter`
//! - Compact binary serialization (`to_bytes` / `from_bytes`) using varint tag IDs
//!
//! Pure `no_std` + `alloc` module; host-tested via `rustc --edition 2021 --test`.

#![cfg_attr(not(test), allow(dead_code))]

#[cfg(test)]
extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

/// Binary magic header for serialized [`TagIndex`] blobs.
pub const MAGIC: &[u8; 4] = b"LTAG";
/// Binary wire format version.
pub const FORMAT_VERSION: u8 = 1;

/// Color label associated with a tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TagColor {
    None,
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
    Pink,
    Gray,
    Custom(u8, u8, u8),
}

impl TagColor {
    /// Convert a tag color to a 24-bit `0xRRGGBB` value (`0` for `None`).
    pub const fn to_rgb(self) -> u32 {
        match self {
            TagColor::None => 0x00_0000,
            TagColor::Red => 0xE0_5252,
            TagColor::Orange => 0xE8_8D3F,
            TagColor::Yellow => 0xE5_C04A,
            TagColor::Green => 0x4E_B870,
            TagColor::Blue => 0x4C_8CE5,
            TagColor::Purple => 0x9B_6CE5,
            TagColor::Pink => 0xE0_6CA8,
            TagColor::Gray => 0x8A_9199,
            TagColor::Custom(r, g, b) => ((r as u32) << 16) | ((g as u32) << 8) | (b as u32),
        }
    }

    const fn wire_code(self) -> u8 {
        match self {
            TagColor::None => 0,
            TagColor::Red => 1,
            TagColor::Orange => 2,
            TagColor::Yellow => 3,
            TagColor::Green => 4,
            TagColor::Blue => 5,
            TagColor::Purple => 6,
            TagColor::Pink => 7,
            TagColor::Gray => 8,
            TagColor::Custom(_, _, _) => 9,
        }
    }
}

/// Tag definition stored in [`TagIndex`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagDef {
    /// Display name (preserved casing, trimmed).
    pub name: String,
    /// Color label.
    pub color: TagColor,
}

/// Indexed file metadata record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRecord {
    pub path: String,
    pub size: u64,
    /// Modification timestamp (Unix epoch seconds).
    pub modified: u64,
}

impl FileRecord {
    /// Return the file extension without leading `.`, if any.
    ///
    /// Dotfiles like `/home/.bashrc` with no trailing extension return `None`.
    pub fn extension(&self) -> Option<&str> {
        let base = self.path.rsplit('/').next().unwrap_or(&self.path);
        match base.rfind('.') {
            Some(idx) if idx > 0 && idx + 1 < base.len() => Some(&base[idx + 1..]),
            _ => None,
        }
    }
}

/// Boolean query AST for Smart Folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TagQuery {
    /// Matches files carrying the given tag (ASCII case-insensitive).
    HasTag(String),
    /// Matches indexed files NOT carrying the given tag (ASCII case-insensitive).
    NotTag(String),
    /// Logical conjunction of sub-queries (empty `And` matches all indexed files).
    And(Vec<TagQuery>),
    /// Logical disjunction of sub-queries (empty `Or` matches no files).
    Or(Vec<TagQuery>),
    /// Matches files whose extension equals the given string (ASCII case-insensitive,
    /// optional leading `.` ignored).
    ExtIs(String),
    /// Matches files whose size satisfies `min <= size <= max`.
    SizeBetween { min: u64, max: u64 },
    /// Matches files strictly modified after `timestamp` (`modified > timestamp`).
    ModifiedAfter(u64),
}

/// Named saved smart folder backed by a [`TagQuery`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmartFolder {
    pub name: String,
    pub query: TagQuery,
}

/// Error returned while deserializing a [`TagIndex`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagSerializeError {
    BadMagic,
    UnsupportedVersion(u8),
    UnexpectedEof,
    VarintOverflow,
    InvalidUtf8,
    InvalidColorCode(u8),
    InvalidTagId(u32),
}

fn normalize_tag(tag: &str) -> String {
    tag.trim().to_ascii_lowercase()
}

/// Fast multi-tag file index with bidirectional inverted maps and smart-folder queries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagIndex {
    /// Canonical lowercase tag key -> definition (display name + color).
    tags: BTreeMap<String, TagDef>,
    /// File path -> metadata record.
    files: BTreeMap<String, FileRecord>,
    /// Inverted index: canonical tag key -> set of file paths.
    tag_to_files: BTreeMap<String, BTreeSet<String>>,
    /// Forward index: file path -> set of canonical tag keys.
    file_to_tags: BTreeMap<String, BTreeSet<String>>,
}

impl TagIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tag_count(&self) -> usize {
        self.tags.len()
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Define a new color-coded tag or update the color/display name of an existing tag.
    /// Returns the canonical lowercase key.
    pub fn define_tag(&mut self, name: &str, color: TagColor) -> String {
        let trimmed = name.trim();
        let key = normalize_tag(trimmed);
        if key.is_empty() {
            return key;
        }
        self.tags.insert(
            key.clone(),
            TagDef {
                name: String::from(trimmed),
                color,
            },
        );
        self.tag_to_files.entry(key.clone()).or_default();
        key
    }

    pub fn tag_def(&self, name: &str) -> Option<&TagDef> {
        self.tags.get(&normalize_tag(name))
    }

    pub fn tag_color(&self, name: &str) -> Option<TagColor> {
        self.tag_def(name).map(|d| d.color)
    }

    pub fn set_tag_color(&mut self, name: &str, color: TagColor) -> bool {
        let key = normalize_tag(name);
        if let Some(def) = self.tags.get_mut(&key) {
            def.color = color;
            true
        } else {
            false
        }
    }

    /// Remove a tag definition and strip it from all indexed files.
    pub fn delete_tag(&mut self, name: &str) -> bool {
        let key = normalize_tag(name);
        if self.tags.remove(&key).is_none() {
            return false;
        }
        if let Some(paths) = self.tag_to_files.remove(&key) {
            for p in paths {
                if let Some(set) = self.file_to_tags.get_mut(&p) {
                    set.remove(&key);
                }
            }
        }
        true
    }

    /// Insert or update a file's metadata without losing any existing tags.
    pub fn upsert_file(&mut self, path: &str, size: u64, modified: u64) {
        self.files.insert(
            String::from(path),
            FileRecord {
                path: String::from(path),
                size,
                modified,
            },
        );
        self.file_to_tags.entry(String::from(path)).or_default();
    }

    pub fn file_record(&self, path: &str) -> Option<&FileRecord> {
        self.files.get(path)
    }

    /// Remove a file from the index and all inverted tag sets.
    pub fn remove_file(&mut self, path: &str) -> bool {
        let removed = self.files.remove(path).is_some();
        if let Some(tag_keys) = self.file_to_tags.remove(path) {
            for tk in tag_keys {
                if let Some(files) = self.tag_to_files.get_mut(&tk) {
                    files.remove(path);
                }
            }
        }
        removed
    }

    /// Rename a file path in the index, preserving its metadata and all tag associations.
    pub fn rename_file(&mut self, old_path: &str, new_path: &str) -> bool {
        if old_path == new_path {
            return self.files.contains_key(old_path);
        }
        let Some(mut rec) = self.files.remove(old_path) else {
            return false;
        };
        rec.path = String::from(new_path);
        self.files.insert(String::from(new_path), rec);

        if let Some(tag_keys) = self.file_to_tags.remove(old_path) {
            for tk in &tag_keys {
                if let Some(files) = self.tag_to_files.get_mut(tk) {
                    files.remove(old_path);
                    files.insert(String::from(new_path));
                }
            }
            self.file_to_tags.insert(String::from(new_path), tag_keys);
        }
        true
    }

    /// Attach a tag to a file. Auto-registers the file (size=0, modified=0) or tag
    /// (`TagColor::None`) if not already present.
    pub fn tag_file(&mut self, path: &str, tag: &str) {
        let key = normalize_tag(tag);
        if key.is_empty() {
            return;
        }
        if !self.tags.contains_key(&key) {
            self.define_tag(tag.trim(), TagColor::None);
        }
        if !self.files.contains_key(path) {
            self.upsert_file(path, 0, 0);
        }
        self.tag_to_files
            .entry(key.clone())
            .or_default()
            .insert(String::from(path));
        self.file_to_tags
            .entry(String::from(path))
            .or_default()
            .insert(key);
    }

    /// Detach a tag from a file. Returns `true` if the association existed.
    pub fn untag_file(&mut self, path: &str, tag: &str) -> bool {
        let key = normalize_tag(tag);
        let removed_fwd = self
            .file_to_tags
            .get_mut(path)
            .map(|s| s.remove(&key))
            .unwrap_or(false);
        let removed_inv = self
            .tag_to_files
            .get_mut(&key)
            .map(|s| s.remove(path))
            .unwrap_or(false);
        removed_fwd || removed_inv
    }

    /// Direct read-only access to the inverted `tag -> files` map.
    pub fn tag_to_files_map(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.tag_to_files
    }

    /// Direct read-only access to the forward `file -> tags` map.
    pub fn file_to_tags_map(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.file_to_tags
    }

    /// Return all tag definitions attached to `path`.
    pub fn tags_for_file(&self, path: &str) -> Vec<&TagDef> {
        let Some(keys) = self.file_to_tags.get(path) else {
            return Vec::new();
        };
        keys.iter().filter_map(|k| self.tags.get(k)).collect()
    }

    /// Return all file records carrying `tag`.
    pub fn files_with_tag(&self, tag: &str) -> Vec<&FileRecord> {
        let key = normalize_tag(tag);
        let Some(paths) = self.tag_to_files.get(&key) else {
            return Vec::new();
        };
        paths.iter().filter_map(|p| self.files.get(p)).collect()
    }

    /// Return all defined tags in deterministic sorted order.
    pub fn all_tags(&self) -> Vec<&TagDef> {
        self.tags.values().collect()
    }

    /// Evaluate a boolean [`TagQuery`] and return the sorted set of matching file paths.
    pub fn evaluate(&self, query: &TagQuery) -> BTreeSet<String> {
        match query {
            TagQuery::HasTag(tag) => {
                let key = normalize_tag(tag);
                self.tag_to_files.get(&key).cloned().unwrap_or_default()
            }
            TagQuery::NotTag(tag) => {
                let key = normalize_tag(tag);
                let excluded = self.tag_to_files.get(&key);
                self.files
                    .keys()
                    .filter(|p| excluded.map_or(true, |set| !set.contains(*p)))
                    .cloned()
                    .collect()
            }
            TagQuery::And(subs) => {
                if subs.is_empty() {
                    return self.files.keys().cloned().collect();
                }
                let mut acc = self.evaluate(&subs[0]);
                for sub in &subs[1..] {
                    if acc.is_empty() {
                        break;
                    }
                    let next = self.evaluate(sub);
                    acc.retain(|p| next.contains(p));
                }
                acc
            }
            TagQuery::Or(subs) => {
                let mut acc = BTreeSet::new();
                for sub in subs {
                    for p in self.evaluate(sub) {
                        acc.insert(p);
                    }
                }
                acc
            }
            TagQuery::ExtIs(ext) => {
                let wanted = ext.trim().trim_start_matches('.');
                self.files
                    .values()
                    .filter(|rec| {
                        rec.extension()
                            .map_or(false, |e| e.eq_ignore_ascii_case(wanted))
                    })
                    .map(|rec| rec.path.clone())
                    .collect()
            }
            TagQuery::SizeBetween { min, max } => self
                .files
                .values()
                .filter(|rec| rec.size >= *min && rec.size <= *max)
                .map(|rec| rec.path.clone())
                .collect(),
            TagQuery::ModifiedAfter(ts) => self
                .files
                .values()
                .filter(|rec| rec.modified > *ts)
                .map(|rec| rec.path.clone())
                .collect(),
        }
    }

    /// Evaluate a [`TagQuery`] and return matching [`FileRecord`] references.
    pub fn query_records(&self, query: &TagQuery) -> Vec<&FileRecord> {
        self.evaluate(query)
            .into_iter()
            .filter_map(|p| self.files.get(&p))
            .collect()
    }

    /// Serialize the index into a compact binary format using LEB128 varints and
    /// integer tag IDs (eliminating repeated tag string storage).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(FORMAT_VERSION);

        // Assign compact 0-based tag IDs in deterministic BTreeMap order.
        let mut key_to_id: BTreeMap<&str, u32> = BTreeMap::new();
        write_varint(self.tags.len() as u64, &mut out);
        for (idx, (key, def)) in self.tags.iter().enumerate() {
            key_to_id.insert(key.as_str(), idx as u32);
            write_str(&def.name, &mut out);
            out.push(def.color.wire_code());
            if let TagColor::Custom(r, g, b) = def.color {
                out.push(r);
                out.push(g);
                out.push(b);
            }
        }

        // Write file records with compact tag ID lists.
        write_varint(self.files.len() as u64, &mut out);
        for (path, rec) in &self.files {
            write_str(path, &mut out);
            write_varint(rec.size, &mut out);
            write_varint(rec.modified, &mut out);
            let attached = self.file_to_tags.get(path);
            let count = attached.map_or(0, |s| s.len());
            write_varint(count as u64, &mut out);
            if let Some(tag_keys) = attached {
                for tk in tag_keys {
                    let id = key_to_id[tk.as_str()];
                    write_varint(id as u64, &mut out);
                }
            }
        }
        out
    }

    /// Deserialize a [`TagIndex`] from bytes produced by [`TagIndex::to_bytes`],
    /// rebuilding both `tag_to_files` and `file_to_tags` maps.
    pub fn from_bytes(data: &[u8]) -> Result<Self, TagSerializeError> {
        if data.len() < 5 {
            return Err(TagSerializeError::UnexpectedEof);
        }
        if &data[..4] != MAGIC {
            return Err(TagSerializeError::BadMagic);
        }
        let version = data[4];
        if version != FORMAT_VERSION {
            return Err(TagSerializeError::UnsupportedVersion(version));
        }
        let mut cursor = 5usize;

        let tag_count = read_varint(data, &mut cursor)? as usize;
        let mut index = TagIndex::new();
        let mut id_to_key: Vec<String> = Vec::with_capacity(tag_count.min(1024));

        for _ in 0..tag_count {
            let name = read_str(data, &mut cursor)?;
            let code = read_u8(data, &mut cursor)?;
            let color = match code {
                0 => TagColor::None,
                1 => TagColor::Red,
                2 => TagColor::Orange,
                3 => TagColor::Yellow,
                4 => TagColor::Green,
                5 => TagColor::Blue,
                6 => TagColor::Purple,
                7 => TagColor::Pink,
                8 => TagColor::Gray,
                9 => {
                    let r = read_u8(data, &mut cursor)?;
                    let g = read_u8(data, &mut cursor)?;
                    let b = read_u8(data, &mut cursor)?;
                    TagColor::Custom(r, g, b)
                }
                other => return Err(TagSerializeError::InvalidColorCode(other)),
            };
            let key = index.define_tag(&name, color);
            id_to_key.push(key);
        }

        let file_count = read_varint(data, &mut cursor)? as usize;
        for _ in 0..file_count {
            let path = read_str(data, &mut cursor)?;
            let size = read_varint(data, &mut cursor)?;
            let modified = read_varint(data, &mut cursor)?;
            index.upsert_file(&path, size, modified);
            let attached_count = read_varint(data, &mut cursor)? as usize;
            for _ in 0..attached_count {
                let raw_id = read_varint(data, &mut cursor)?;
                let id = u32::try_from(raw_id).map_err(|_| TagSerializeError::VarintOverflow)?;
                let key = id_to_key
                    .get(id as usize)
                    .ok_or(TagSerializeError::InvalidTagId(id))?
                    .clone();
                index
                    .tag_to_files
                    .entry(key.clone())
                    .or_default()
                    .insert(path.clone());
                index
                    .file_to_tags
                    .entry(path.clone())
                    .or_default()
                    .insert(key);
            }
        }

        Ok(index)
    }
}

fn write_varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let mut byte = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn read_u8(data: &[u8], cursor: &mut usize) -> Result<u8, TagSerializeError> {
    let b = *data.get(*cursor).ok_or(TagSerializeError::UnexpectedEof)?;
    *cursor += 1;
    Ok(b)
}

fn read_varint(data: &[u8], cursor: &mut usize) -> Result<u64, TagSerializeError> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        let byte = read_u8(data, cursor)?;
        if shift >= 64 || (shift == 63 && (byte & 0x7F) > 1) {
            return Err(TagSerializeError::VarintOverflow);
        }
        result |= ((byte & 0x7F) as u64) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
}

fn write_str(s: &str, out: &mut Vec<u8>) {
    write_varint(s.len() as u64, out);
    out.extend_from_slice(s.as_bytes());
}

fn read_str(data: &[u8], cursor: &mut usize) -> Result<String, TagSerializeError> {
    let len = read_varint(data, cursor)? as usize;
    let end = cursor
        .checked_add(len)
        .ok_or(TagSerializeError::UnexpectedEof)?;
    if end > data.len() {
        return Err(TagSerializeError::UnexpectedEof);
    }
    let s = core::str::from_utf8(&data[*cursor..end])
        .map_err(|_| TagSerializeError::InvalidUtf8)?;
    *cursor = end;
    Ok(String::from(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_index() -> TagIndex {
        let mut idx = TagIndex::new();
        idx.define_tag("Work", TagColor::Blue);
        idx.define_tag("Urgent", TagColor::Red);
        idx.define_tag("Archive", TagColor::Gray);
        idx.define_tag("Photo", TagColor::Custom(12, 200, 180));

        idx.upsert_file("/docs/report.pdf", 250_000, 1_700_000_500);
        idx.upsert_file("/docs/notes.md", 4_096, 1_700_001_000);
        idx.upsert_file("/docs/old.pdf", 800_000, 1_600_000_000);
        idx.upsert_file("/photos/sunset.JPG", 5_200_000, 1_700_002_000);
        idx.upsert_file("/home/.bashrc", 1_024, 1_700_000_100);

        idx.tag_file("/docs/report.pdf", "work");
        idx.tag_file("/docs/report.pdf", "URGENT");
        idx.tag_file("/docs/notes.md", "Work");
        idx.tag_file("/docs/old.pdf", "work");
        idx.tag_file("/docs/old.pdf", "archive");
        idx.tag_file("/photos/sunset.JPG", "photo");
        idx.tag_file("/photos/sunset.JPG", "urgent");
        idx
    }

    #[test]
    fn color_coded_tags_and_bidirectional_inverted_maps() {
        let mut idx = sample_index();
        assert_eq!(idx.tag_count(), 4);
        assert_eq!(idx.file_count(), 5);
        assert_eq!(idx.tag_color("work"), Some(TagColor::Blue));
        assert_eq!(idx.tag_color("photo"), Some(TagColor::Custom(12, 200, 180)));
        assert_eq!(TagColor::Custom(0x12, 0x34, 0x56).to_rgb(), 0x123456);

        // Inverted map consistency
        let work_files: Vec<&str> = idx
            .files_with_tag("WORK")
            .into_iter()
            .map(|r| r.path.as_str())
            .collect();
        assert_eq!(
            work_files,
            vec!["/docs/notes.md", "/docs/old.pdf", "/docs/report.pdf"]
        );

        let report_tags: Vec<&str> = idx
            .tags_for_file("/docs/report.pdf")
            .into_iter()
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(report_tags, vec!["Urgent", "Work"]);

        // Rename preserves tags in both inverted and forward maps
        assert!(idx.rename_file("/docs/report.pdf", "/docs/q4_report.pdf"));
        assert!(idx.file_record("/docs/report.pdf").is_none());
        assert!(idx
            .tag_to_files_map()
            .get("urgent")
            .unwrap()
            .contains("/docs/q4_report.pdf"));
        assert!(!idx
            .tag_to_files_map()
            .get("urgent")
            .unwrap()
            .contains("/docs/report.pdf"));

        // Delete tag strips it from all files
        assert!(idx.delete_tag("urgent"));
        assert_eq!(idx.tags_for_file("/docs/q4_report.pdf").len(), 1);
    }

    #[test]
    fn boolean_smart_folder_queries_all_operators() {
        let idx = sample_index();

        // Active work PDFs: HasTag("work") AND NotTag("archive") AND ExtIs("pdf")
        let q1 = TagQuery::And(vec![
            TagQuery::HasTag("work".into()),
            TagQuery::NotTag("archive".into()),
            TagQuery::ExtIs(".PDF".into()),
        ]);
        let r1: Vec<String> = idx.evaluate(&q1).into_iter().collect();
        assert_eq!(r1, vec!["/docs/report.pdf"]);

        // Urgent OR Photo, modified after 1_700_000_500 (strict >)
        let q2 = TagQuery::And(vec![
            TagQuery::Or(vec![
                TagQuery::HasTag("urgent".into()),
                TagQuery::HasTag("photo".into()),
            ]),
            TagQuery::ModifiedAfter(1_700_000_500),
        ]);
        let r2: Vec<String> = idx.evaluate(&q2).into_iter().collect();
        assert_eq!(r2, vec!["/photos/sunset.JPG"]);

        // SizeBetween inclusive check
        let q3 = TagQuery::SizeBetween {
            min: 4_096,
            max: 250_000,
        };
        let r3: Vec<String> = idx.evaluate(&q3).into_iter().collect();
        assert_eq!(r3, vec!["/docs/notes.md", "/docs/report.pdf"]);

        // Case-insensitive extension matching and dotfile non-extension handling
        let jpgs: Vec<String> = idx.evaluate(&TagQuery::ExtIs("jpg".into())).into_iter().collect();
        assert_eq!(jpgs, vec!["/photos/sunset.JPG"]);
        assert_eq!(idx.file_record("/home/.bashrc").unwrap().extension(), None);
    }

    #[test]
    fn compact_serialization_roundtrip_and_corruption_rejection() {
        let idx = sample_index();
        let bytes = idx.to_bytes();
        assert!(bytes.starts_with(MAGIC));

        let restored = TagIndex::from_bytes(&bytes).expect("valid blob must deserialize");
        assert_eq!(restored, idx);

        // Verify inverted maps work identically after deserialization
        let smart = TagQuery::And(vec![
            TagQuery::HasTag("work".into()),
            TagQuery::ModifiedAfter(1_700_000_000),
        ]);
        assert_eq!(restored.evaluate(&smart), idx.evaluate(&smart));

        // Bad magic
        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert_eq!(
            TagIndex::from_bytes(&bad_magic),
            Err(TagSerializeError::BadMagic)
        );

        // Unsupported version
        let mut bad_ver = bytes.clone();
        bad_ver[4] = 99;
        assert_eq!(
            TagIndex::from_bytes(&bad_ver),
            Err(TagSerializeError::UnsupportedVersion(99))
        );

        // Truncated payload
        assert_eq!(
            TagIndex::from_bytes(&bytes[..bytes.len() - 3]),
            Err(TagSerializeError::UnexpectedEof)
        );
    }

    #[test]
    fn untag_remove_and_empty_boolean_smart_folder_semantics() {
        let mut idx = sample_index();
        assert_eq!(idx.evaluate(&TagQuery::And(vec![])).len(), 5);
        assert_eq!(idx.evaluate(&TagQuery::Or(vec![])).len(), 0);

        let folder = SmartFolder {
            name: "Active Work".into(),
            query: TagQuery::And(vec![
                TagQuery::HasTag("work".into()),
                TagQuery::NotTag("archive".into()),
            ]),
        };
        let recs = idx.query_records(&folder.query);
        assert_eq!(recs.len(), 2);

        // Untag and remove keep inverted maps clean
        assert!(idx.untag_file("/docs/notes.md", "work"));
        assert!(!idx
            .tag_to_files_map()
            .get("work")
            .unwrap()
            .contains("/docs/notes.md"));
        assert!(idx.remove_file("/docs/report.pdf"));
        assert_eq!(idx.query_records(&folder.query).len(), 0);
        assert_eq!(idx.file_count(), 4);
    }
}
