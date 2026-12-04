// SPDX-License-Identifier: GPL-3.0-only
//! Hierarchical bookmarks store and frecency-weighted omnibox index (`#![no_std]` + `alloc`).
//!
//! Provides:
//! - [`BookmarkStore`]: hierarchical folders, tags, URL canonicalization/deduplication,
//!   and pure-`no_std` JSON export & import.
//! - [`OmniboxIndex`]: combines bookmarks and visit history with recency-weighted frecency
//!   scoring and prefix/word-boundary/fuzzy title+URL+tag ranking via
//!   [`OmniboxIndex::suggest`].

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write;

/// Unique identifier for a bookmark folder.
pub type FolderId = u64;

/// Unique identifier for a bookmark entry.
pub type BookmarkId = u64;

/// Fixed identifier of the root bookmark folder.
pub const ROOT_FOLDER_ID: FolderId = 0;

/// Errors returned by [`BookmarkStore`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BookmarkError {
    EmptyUrl,
    EmptyName,
    FolderNotFound(FolderId),
    BookmarkNotFound(BookmarkId),
    CannotRemoveRoot,
    CycleDetected,
    InvalidJson(String),
}

/// A folder node in the bookmark hierarchy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookmarkFolder {
    pub id: FolderId,
    pub parent_id: Option<FolderId>,
    pub name: String,
    pub created_ms: u64,
}

/// A single bookmarked URL with folder placement and normalized tags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub id: BookmarkId,
    pub folder_id: FolderId,
    pub url: String,
    pub title: String,
    pub tags: Vec<String>,
    pub created_ms: u64,
    pub updated_ms: u64,
}

/// Canonical key for URL deduplication:
/// trims whitespace, lowercases scheme and host, strips default `:80`/`:443` ports,
/// and removes a lone trailing `/` when there is no query or fragment.
pub fn normalize_url_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Some(scheme_end) = trimmed.find("://") else {
        return trimmed.to_ascii_lowercase();
    };
    let scheme = trimmed[..scheme_end].to_ascii_lowercase();
    let rest = &trimmed[scheme_end + 3..];
    let authority_end = rest
        .find(|c| c == '/' || c == '?' || c == '#')
        .unwrap_or(rest.len());
    let mut authority = rest[..authority_end].to_ascii_lowercase();
    if scheme == "http" && authority.ends_with(":80") {
        authority.truncate(authority.len() - 3);
    } else if scheme == "https" && authority.ends_with(":443") {
        authority.truncate(authority.len() - 4);
    }
    let tail = &rest[authority_end..];
    let normalized_tail = if tail == "/" { "" } else { tail };
    let mut out = String::with_capacity(scheme.len() + 3 + authority.len() + normalized_tail.len());
    out.push_str(&scheme);
    out.push_str("://");
    out.push_str(&authority);
    out.push_str(normalized_tail);
    out
}

fn normalize_tags(tags: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in tags {
        let t = raw.trim().to_ascii_lowercase();
        if !t.is_empty() && !out.iter().any(|existing| existing == &t) {
            out.push(t);
        }
    }
    out.sort();
    out
}

fn merge_tags(existing: &mut Vec<String>, extra: &[&str]) {
    for raw in extra {
        let t = raw.trim().to_ascii_lowercase();
        if !t.is_empty() && !existing.iter().any(|cur| cur == &t) {
            existing.push(t);
        }
    }
    existing.sort();
}

/// Hierarchical bookmark store with folders, tags, URL deduplication, and JSON I/O.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookmarkStore {
    folders: Vec<BookmarkFolder>,
    bookmarks: Vec<Bookmark>,
    next_folder_id: FolderId,
    next_bookmark_id: BookmarkId,
}

impl Default for BookmarkStore {
    fn default() -> Self {
        Self::new()
    }
}

impl BookmarkStore {
    /// Creates a new store containing the root `"Bookmarks"` folder (`id = 0`).
    pub fn new() -> Self {
        Self {
            folders: vec![BookmarkFolder {
                id: ROOT_FOLDER_ID,
                parent_id: None,
                name: String::from("Bookmarks"),
                created_ms: 0,
            }],
            bookmarks: Vec::new(),
            next_folder_id: 1,
            next_bookmark_id: 1,
        }
    }

    /// Number of bookmarks in the store.
    pub fn len(&self) -> usize {
        self.bookmarks.len()
    }

    /// Whether the store has no bookmarks.
    pub fn is_empty(&self) -> bool {
        self.bookmarks.is_empty()
    }

    /// All folders in the store (including the root folder).
    pub fn folders(&self) -> &[BookmarkFolder] {
        &self.folders
    }

    /// All bookmarks in the store.
    pub fn bookmarks(&self) -> &[Bookmark] {
        &self.bookmarks
    }

    /// Looks up a folder by ID.
    pub fn folder(&self, id: FolderId) -> Option<&BookmarkFolder> {
        self.folders.iter().find(|f| f.id == id)
    }

    /// Looks up a bookmark by ID.
    pub fn bookmark(&self, id: BookmarkId) -> Option<&Bookmark> {
        self.bookmarks.iter().find(|b| b.id == id)
    }

    /// Looks up a bookmark by URL (using canonical URL matching).
    pub fn find_by_url(&self, url: &str) -> Option<&Bookmark> {
        let key = normalize_url_key(url);
        if key.is_empty() {
            return None;
        }
        self.bookmarks
            .iter()
            .find(|b| normalize_url_key(&b.url) == key)
    }

    /// Returns `true` if a bookmark with this URL (canonicalized) exists.
    pub fn contains_url(&self, url: &str) -> bool {
        self.find_by_url(url).is_some()
    }

    /// Creates a subfolder under `parent_id`.
    pub fn create_folder(
        &mut self,
        parent_id: FolderId,
        name: &str,
        now_ms: u64,
    ) -> Result<FolderId, BookmarkError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(BookmarkError::EmptyName);
        }
        if self.folder(parent_id).is_none() {
            return Err(BookmarkError::FolderNotFound(parent_id));
        }
        let id = self.next_folder_id;
        self.next_folder_id += 1;
        self.folders.push(BookmarkFolder {
            id,
            parent_id: Some(parent_id),
            name: String::from(trimmed),
            created_ms: now_ms,
        });
        Ok(id)
    }

    /// Renames a folder.
    pub fn rename_folder(
        &mut self,
        folder_id: FolderId,
        new_name: &str,
    ) -> Result<(), BookmarkError> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err(BookmarkError::EmptyName);
        }
        let folder = self
            .folders
            .iter_mut()
            .find(|f| f.id == folder_id)
            .ok_or(BookmarkError::FolderNotFound(folder_id))?;
        folder.name = String::from(trimmed);
        Ok(())
    }

    /// Moves `folder_id` under `new_parent`, rejecting cycles and moving the root folder.
    pub fn move_folder(
        &mut self,
        folder_id: FolderId,
        new_parent: FolderId,
    ) -> Result<(), BookmarkError> {
        if folder_id == ROOT_FOLDER_ID {
            return Err(BookmarkError::CycleDetected);
        }
        if self.folder(folder_id).is_none() {
            return Err(BookmarkError::FolderNotFound(folder_id));
        }
        if self.folder(new_parent).is_none() {
            return Err(BookmarkError::FolderNotFound(new_parent));
        }
        // Walk ancestors of new_parent to make sure folder_id is not an ancestor.
        let mut cursor = Some(new_parent);
        while let Some(cur) = cursor {
            if cur == folder_id {
                return Err(BookmarkError::CycleDetected);
            }
            cursor = self.folder(cur).and_then(|f| f.parent_id);
        }
        if let Some(f) = self.folders.iter_mut().find(|f| f.id == folder_id) {
            f.parent_id = Some(new_parent);
        }
        Ok(())
    }

    /// Removes a folder. If `recursive` is `true`, removes all descendant folders and their
    /// bookmarks; otherwise reparents direct children and bookmarks to the folder's parent.
    pub fn remove_folder(
        &mut self,
        folder_id: FolderId,
        recursive: bool,
    ) -> Result<(), BookmarkError> {
        if folder_id == ROOT_FOLDER_ID {
            return Err(BookmarkError::CannotRemoveRoot);
        }
        let parent_id = self
            .folder(folder_id)
            .ok_or(BookmarkError::FolderNotFound(folder_id))?
            .parent_id
            .unwrap_or(ROOT_FOLDER_ID);

        if recursive {
            let mut to_remove = vec![folder_id];
            let mut idx = 0;
            while idx < to_remove.len() {
                let cur = to_remove[idx];
                idx += 1;
                for f in &self.folders {
                    if f.parent_id == Some(cur) && !to_remove.contains(&f.id) {
                        to_remove.push(f.id);
                    }
                }
            }
            self.folders.retain(|f| !to_remove.contains(&f.id));
            self.bookmarks.retain(|b| !to_remove.contains(&b.folder_id));
        } else {
            for f in &mut self.folders {
                if f.parent_id == Some(folder_id) {
                    f.parent_id = Some(parent_id);
                }
            }
            for b in &mut self.bookmarks {
                if b.folder_id == folder_id {
                    b.folder_id = parent_id;
                }
            }
            self.folders.retain(|f| f.id != folder_id);
        }
        Ok(())
    }

    /// Direct child folders of `parent_id`.
    pub fn subfolders(&self, parent_id: FolderId) -> Vec<&BookmarkFolder> {
        self.folders
            .iter()
            .filter(|f| f.parent_id == Some(parent_id))
            .collect()
    }

    /// Breadcrumb path of folder names from root down to `folder_id`.
    pub fn folder_path(&self, folder_id: FolderId) -> Vec<&str> {
        let mut chain = Vec::new();
        let mut cursor = Some(folder_id);
        let mut guard = 0usize;
        while let Some(id) = cursor {
            if guard > self.folders.len() {
                break;
            }
            guard += 1;
            let Some(f) = self.folder(id) else {
                break;
            };
            chain.push(f.name.as_str());
            cursor = f.parent_id;
        }
        chain.reverse();
        chain
    }

    /// Adds a bookmark, deduplicating by canonical URL.
    ///
    /// If a bookmark with the same canonical URL already exists, updates its title (when
    /// non-empty), moves it to `folder_id`, merges any new tags, updates `updated_ms`, and
    /// returns the existing [`BookmarkId`].
    pub fn add_bookmark(
        &mut self,
        folder_id: FolderId,
        url: &str,
        title: &str,
        tags: &[&str],
        now_ms: u64,
    ) -> Result<BookmarkId, BookmarkError> {
        let trimmed_url = url.trim();
        if trimmed_url.is_empty() {
            return Err(BookmarkError::EmptyUrl);
        }
        if self.folder(folder_id).is_none() {
            return Err(BookmarkError::FolderNotFound(folder_id));
        }
        let key = normalize_url_key(trimmed_url);
        if let Some(existing) = self
            .bookmarks
            .iter_mut()
            .find(|b| normalize_url_key(&b.url) == key)
        {
            existing.folder_id = folder_id;
            let trimmed_title = title.trim();
            if !trimmed_title.is_empty() {
                existing.title = String::from(trimmed_title);
            }
            merge_tags(&mut existing.tags, tags);
            existing.updated_ms = now_ms;
            return Ok(existing.id);
        }

        let id = self.next_bookmark_id;
        self.next_bookmark_id += 1;
        let trimmed_title = title.trim();
        let resolved_title = if trimmed_title.is_empty() {
            String::from(trimmed_url)
        } else {
            String::from(trimmed_title)
        };
        self.bookmarks.push(Bookmark {
            id,
            folder_id,
            url: String::from(trimmed_url),
            title: resolved_title,
            tags: normalize_tags(tags),
            created_ms: now_ms,
            updated_ms: now_ms,
        });
        Ok(id)
    }

    /// Removes a bookmark by ID.
    pub fn remove_bookmark(&mut self, id: BookmarkId) -> bool {
        if let Some(pos) = self.bookmarks.iter().position(|b| b.id == id) {
            self.bookmarks.remove(pos);
            true
        } else {
            false
        }
    }

    /// Removes a bookmark by canonical URL.
    pub fn remove_by_url(&mut self, url: &str) -> bool {
        let key = normalize_url_key(url);
        if key.is_empty() {
            return false;
        }
        if let Some(pos) = self
            .bookmarks
            .iter()
            .position(|b| normalize_url_key(&b.url) == key)
        {
            self.bookmarks.remove(pos);
            true
        } else {
            false
        }
    }

    /// Moves a bookmark to another folder.
    pub fn move_bookmark(
        &mut self,
        id: BookmarkId,
        folder_id: FolderId,
        now_ms: u64,
    ) -> Result<(), BookmarkError> {
        if self.folder(folder_id).is_none() {
            return Err(BookmarkError::FolderNotFound(folder_id));
        }
        let bm = self
            .bookmarks
            .iter_mut()
            .find(|b| b.id == id)
            .ok_or(BookmarkError::BookmarkNotFound(id))?;
        bm.folder_id = folder_id;
        bm.updated_ms = now_ms;
        Ok(())
    }

    /// Adds a normalized tag to a bookmark.
    pub fn add_tag(
        &mut self,
        id: BookmarkId,
        tag: &str,
        now_ms: u64,
    ) -> Result<(), BookmarkError> {
        let bm = self
            .bookmarks
            .iter_mut()
            .find(|b| b.id == id)
            .ok_or(BookmarkError::BookmarkNotFound(id))?;
        merge_tags(&mut bm.tags, &[tag]);
        bm.updated_ms = now_ms;
        Ok(())
    }

    /// Removes a tag (case-insensitive) from a bookmark.
    pub fn remove_tag(
        &mut self,
        id: BookmarkId,
        tag: &str,
        now_ms: u64,
    ) -> Result<bool, BookmarkError> {
        let needle = tag.trim().to_ascii_lowercase();
        let bm = self
            .bookmarks
            .iter_mut()
            .find(|b| b.id == id)
            .ok_or(BookmarkError::BookmarkNotFound(id))?;
        if let Some(pos) = bm.tags.iter().position(|t| t == &needle) {
            bm.tags.remove(pos);
            bm.updated_ms = now_ms;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Direct bookmarks inside `folder_id`.
    pub fn bookmarks_in_folder(&self, folder_id: FolderId) -> Vec<&Bookmark> {
        self.bookmarks
            .iter()
            .filter(|b| b.folder_id == folder_id)
            .collect()
    }

    /// All bookmarks in `folder_id` and all its descendant folders.
    pub fn bookmarks_in_subtree(&self, folder_id: FolderId) -> Vec<&Bookmark> {
        let mut scope = vec![folder_id];
        let mut idx = 0;
        while idx < scope.len() {
            let cur = scope[idx];
            idx += 1;
            for f in &self.folders {
                if f.parent_id == Some(cur) && !scope.contains(&f.id) {
                    scope.push(f.id);
                }
            }
        }
        self.bookmarks
            .iter()
            .filter(|b| scope.contains(&b.folder_id))
            .collect()
    }

    /// All bookmarks carrying `tag` (case-insensitive).
    pub fn bookmarks_with_tag(&self, tag: &str) -> Vec<&Bookmark> {
        let needle = tag.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        self.bookmarks
            .iter()
            .filter(|b| b.tags.iter().any(|t| t == &needle))
            .collect()
    }

    /// Serializes the entire bookmark store (folders + bookmarks) to JSON.
    pub fn export_json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\"version\":1,\"folders\":[");
        for (i, f) in self.folders.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"id\":{},\"parent_id\":", f.id);
            match f.parent_id {
                Some(pid) => {
                    let _ = write!(out, "{}", pid);
                }
                None => out.push_str("null"),
            }
            out.push_str(",\"name\":");
            push_json_string(&mut out, &f.name);
            let _ = write!(out, ",\"created_ms\":{}}}", f.created_ms);
        }
        out.push_str("],\"bookmarks\":[");
        for (i, b) in self.bookmarks.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"id\":{},\"folder_id\":{},\"url\":", b.id, b.folder_id);
            push_json_string(&mut out, &b.url);
            out.push_str(",\"title\":");
            push_json_string(&mut out, &b.title);
            out.push_str(",\"tags\":[");
            for (ti, tag) in b.tags.iter().enumerate() {
                if ti > 0 {
                    out.push(',');
                }
                push_json_string(&mut out, tag);
            }
            let _ = write!(
                out,
                "],\"created_ms\":{},\"updated_ms\":{}}}",
                b.created_ms, b.updated_ms
            );
        }
        out.push_str("]}");
        out
    }

    /// Deserializes a [`BookmarkStore`] from JSON produced by [`BookmarkStore::export_json`].
    ///
    /// Deduplicates bookmarks by canonical URL and ensures the root folder (`id = 0`) exists.
    pub fn import_json(json: &str) -> Result<Self, BookmarkError> {
        let mut parser = JsonParser::new(json);
        let root = parser.parse_value()?;
        parser.skip_ws();
        if !parser.is_eof() {
            return Err(BookmarkError::InvalidJson(String::from(
                "trailing characters after JSON document",
            )));
        }
        let obj = root
            .as_object()
            .ok_or_else(|| BookmarkError::InvalidJson(String::from("root must be a JSON object")))?;

        let mut folders = Vec::new();
        if let Some(folders_val) = obj_get(obj, "folders") {
            let arr = folders_val.as_array().ok_or_else(|| {
                BookmarkError::InvalidJson(String::from("\"folders\" must be an array"))
            })?;
            for item in arr {
                let fo = item.as_object().ok_or_else(|| {
                    BookmarkError::InvalidJson(String::from("folder entry must be an object"))
                })?;
                let id = obj_get_u64(fo, "id")?;
                let parent_id = match obj_get(fo, "parent_id") {
                    Some(JsonValue::Null) | None => None,
                    Some(JsonValue::Number(n)) => Some(*n),
                    _ => {
                        return Err(BookmarkError::InvalidJson(String::from(
                            "folder \"parent_id\" must be integer or null",
                        )))
                    }
                };
                let name = obj_get_str(fo, "name")?;
                let created_ms = obj_get_opt_u64(fo, "created_ms")?.unwrap_or(0);
                if !folders.iter().any(|f: &BookmarkFolder| f.id == id) {
                    folders.push(BookmarkFolder {
                        id,
                        parent_id,
                        name: String::from(name),
                        created_ms,
                    });
                }
            }
        }

        if !folders.iter().any(|f| f.id == ROOT_FOLDER_ID) {
            folders.insert(
                0,
                BookmarkFolder {
                    id: ROOT_FOLDER_ID,
                    parent_id: None,
                    name: String::from("Bookmarks"),
                    created_ms: 0,
                },
            );
        }

        let mut max_folder_id = ROOT_FOLDER_ID;
        for f in &folders {
            if f.id > max_folder_id {
                max_folder_id = f.id;
            }
        }
        // Sanitize dangling folder parent references to root.
        let valid_folder_ids: Vec<FolderId> = folders.iter().map(|f| f.id).collect();
        for f in &mut folders {
            if f.id == ROOT_FOLDER_ID {
                f.parent_id = None;
            } else if let Some(pid) = f.parent_id {
                if !valid_folder_ids.contains(&pid) || pid == f.id {
                    f.parent_id = Some(ROOT_FOLDER_ID);
                }
            } else {
                f.parent_id = Some(ROOT_FOLDER_ID);
            }
        }

        let mut bookmarks: Vec<Bookmark> = Vec::new();
        let mut max_bookmark_id = 0u64;
        if let Some(bm_val) = obj_get(obj, "bookmarks") {
            let arr = bm_val.as_array().ok_or_else(|| {
                BookmarkError::InvalidJson(String::from("\"bookmarks\" must be an array"))
            })?;
            for item in arr {
                let bo = item.as_object().ok_or_else(|| {
                    BookmarkError::InvalidJson(String::from("bookmark entry must be an object"))
                })?;
                let id = obj_get_u64(bo, "id")?;
                let raw_folder = obj_get_opt_u64(bo, "folder_id")?.unwrap_or(ROOT_FOLDER_ID);
                let folder_id = if valid_folder_ids.contains(&raw_folder) {
                    raw_folder
                } else {
                    ROOT_FOLDER_ID
                };
                let url = obj_get_str(bo, "url")?.trim();
                if url.is_empty() {
                    continue;
                }
                let title = obj_get_str(bo, "title").unwrap_or(url).trim();
                let mut raw_tags = Vec::new();
                if let Some(tags_val) = obj_get(bo, "tags") {
                    let tarr = tags_val.as_array().ok_or_else(|| {
                        BookmarkError::InvalidJson(String::from("\"tags\" must be an array"))
                    })?;
                    for tv in tarr {
                        let s = tv.as_str().ok_or_else(|| {
                            BookmarkError::InvalidJson(String::from("tag must be a string"))
                        })?;
                        raw_tags.push(s);
                    }
                }
                let created_ms = obj_get_opt_u64(bo, "created_ms")?.unwrap_or(0);
                let updated_ms = obj_get_opt_u64(bo, "updated_ms")?.unwrap_or(created_ms);

                let key = normalize_url_key(url);
                if let Some(existing) = bookmarks
                    .iter_mut()
                    .find(|b| normalize_url_key(&b.url) == key)
                {
                    merge_tags(&mut existing.tags, &raw_tags);
                    if updated_ms >= existing.updated_ms {
                        if !title.is_empty() {
                            existing.title = String::from(title);
                        }
                        existing.folder_id = folder_id;
                        existing.updated_ms = updated_ms;
                    }
                } else {
                    if id > max_bookmark_id {
                        max_bookmark_id = id;
                    }
                    bookmarks.push(Bookmark {
                        id,
                        folder_id,
                        url: String::from(url),
                        title: if title.is_empty() {
                            String::from(url)
                        } else {
                            String::from(title)
                        },
                        tags: normalize_tags(&raw_tags),
                        created_ms,
                        updated_ms,
                    });
                }
            }
        }

        Ok(Self {
            folders,
            bookmarks,
            next_folder_id: max_folder_id + 1,
            next_bookmark_id: max_bookmark_id + 1,
        })
    }
}

// ── Minimal no_std JSON serializer/parser ───────────────────────────────────

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[derive(Debug)]
enum JsonValue {
    Null,
    Bool,
    Number(u64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    fn as_object(&self) -> Option<&[(String, JsonValue)]> {
        match self {
            JsonValue::Object(v) => Some(v),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(v) => Some(v),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

fn obj_get<'a>(obj: &'a [(String, JsonValue)], key: &str) -> Option<&'a JsonValue> {
    obj.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn obj_get_u64(obj: &[(String, JsonValue)], key: &str) -> Result<u64, BookmarkError> {
    match obj_get(obj, key) {
        Some(JsonValue::Number(n)) => Ok(*n),
        _ => Err(BookmarkError::InvalidJson(format!(
            "missing or non-integer field \"{}\"",
            key
        ))),
    }
}

fn obj_get_opt_u64(obj: &[(String, JsonValue)], key: &str) -> Result<Option<u64>, BookmarkError> {
    match obj_get(obj, key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::Number(n)) => Ok(Some(*n)),
        _ => Err(BookmarkError::InvalidJson(format!(
            "field \"{}\" must be an integer",
            key
        ))),
    }
}

fn obj_get_str<'a>(obj: &'a [(String, JsonValue)], key: &str) -> Result<&'a str, BookmarkError> {
    match obj_get(obj, key) {
        Some(JsonValue::Str(s)) => Ok(s.as_str()),
        _ => Err(BookmarkError::InvalidJson(format!(
            "missing or non-string field \"{}\"",
            key
        ))),
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), BookmarkError> {
        self.skip_ws();
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(BookmarkError::InvalidJson(format!(
                "expected '{}' at byte {}",
                expected as char, self.pos
            ))),
        }
    }

    fn parse_value(&mut self) -> Result<JsonValue, BookmarkError> {
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err(BookmarkError::InvalidJson(String::from("unexpected EOF")));
        };
        match b {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => self.parse_string().map(JsonValue::Str),
            b'0'..=b'9' => self.parse_u64().map(JsonValue::Number),
            b'n' => {
                self.expect_literal(b"null")?;
                Ok(JsonValue::Null)
            }
            b't' => {
                self.expect_literal(b"true")?;
                Ok(JsonValue::Bool)
            }
            b'f' => {
                self.expect_literal(b"false")?;
                Ok(JsonValue::Bool)
            }
            _ => Err(BookmarkError::InvalidJson(format!(
                "unexpected byte '{}' at {}",
                b as char, self.pos
            ))),
        }
    }

    fn expect_literal(&mut self, lit: &[u8]) -> Result<(), BookmarkError> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(BookmarkError::InvalidJson(format!(
                "invalid literal at byte {}",
                self.pos
            )))
        }
    }

    fn parse_u64(&mut self) -> Result<u64, BookmarkError> {
        let start = self.pos;
        let mut val: u64 = 0;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                val = val
                    .checked_mul(10)
                    .and_then(|v| v.checked_add((b - b'0') as u64))
                    .ok_or_else(|| {
                        BookmarkError::InvalidJson(String::from("integer overflow in JSON"))
                    })?;
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(BookmarkError::InvalidJson(format!(
                "expected integer at byte {}",
                self.pos
            )));
        }
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, BookmarkError> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                let Some(esc) = self.peek() else {
                    return Err(BookmarkError::InvalidJson(String::from(
                        "unterminated escape sequence",
                    )));
                };
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hex = self.bytes.get(self.pos..self.pos + 4).ok_or_else(|| {
                            BookmarkError::InvalidJson(String::from("truncated \\u escape"))
                        })?;
                        let hex_str = core::str::from_utf8(hex).map_err(|_| {
                            BookmarkError::InvalidJson(String::from("invalid \\u escape"))
                        })?;
                        let code = u32::from_str_radix(hex_str, 16).map_err(|_| {
                            BookmarkError::InvalidJson(String::from("invalid hex in \\u escape"))
                        })?;
                        self.pos += 4;
                        let ch = char::from_u32(code).unwrap_or('\u{FFFD}');
                        out.push(ch);
                    }
                    _ => {
                        return Err(BookmarkError::InvalidJson(format!(
                            "unknown escape '\\{}'",
                            esc as char
                        )))
                    }
                }
            } else if b < 0x80 {
                out.push(b as char);
            } else {
                // Decode multi-byte UTF-8 sequence from remaining slice.
                let start = self.pos - 1;
                let rest = core::str::from_utf8(&self.bytes[start..]).map_err(|_| {
                    BookmarkError::InvalidJson(String::from("invalid UTF-8 in JSON string"))
                })?;
                let ch = rest.chars().next().ok_or_else(|| {
                    BookmarkError::InvalidJson(String::from("unexpected EOF in UTF-8"))
                })?;
                self.pos = start + ch.len_utf8();
                out.push(ch);
            }
        }
        Err(BookmarkError::InvalidJson(String::from(
            "unterminated JSON string",
        )))
    }

    fn parse_array(&mut self) -> Result<JsonValue, BookmarkError> {
        self.expect_byte(b'[')?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => {
                    return Err(BookmarkError::InvalidJson(format!(
                        "expected ',' or ']' at byte {}",
                        self.pos
                    )))
                }
            }
        }
        Ok(JsonValue::Array(items))
    }

    fn parse_object(&mut self) -> Result<JsonValue, BookmarkError> {
        self.expect_byte(b'{')?;
        let mut pairs = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(pairs));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.expect_byte(b':')?;
            let val = self.parse_value()?;
            pairs.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => {
                    return Err(BookmarkError::InvalidJson(format!(
                        "expected ',' or '}}' at byte {}",
                        self.pos
                    )))
                }
            }
        }
        Ok(JsonValue::Object(pairs))
    }
}

// ── Frecency Omnibox Index ──────────────────────────────────────────────────

/// A visit-history record tracked by [`OmniboxIndex`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub visit_count: u32,
    pub typed_count: u32,
    pub last_visit_ms: u64,
}

/// Origin of an omnibox suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OmniboxSource {
    Bookmark,
    History,
    BookmarkAndHistory,
}

/// One ranked suggestion returned by [`OmniboxIndex::suggest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmniboxSuggestion {
    pub url: String,
    pub title: String,
    pub tags: Vec<String>,
    pub source: OmniboxSource,
    pub score: i64,
    pub frecency: u32,
    pub is_bookmarked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexedBookmark {
    url: String,
    title: String,
    tags: Vec<String>,
    updated_ms: u64,
}

const MS_4_HOURS: u64 = 4 * 3_600_000;
const MS_1_DAY: u64 = 24 * 3_600_000;
const MS_7_DAYS: u64 = 7 * MS_1_DAY;
const MS_30_DAYS: u64 = 30 * MS_1_DAY;
const MS_90_DAYS: u64 = 90 * MS_1_DAY;

/// Computes recency decay weight (5..=100) for a timestamp relative to `now_ms`.
pub fn recency_weight(last_visit_ms: u64, now_ms: u64) -> u32 {
    let age = now_ms.saturating_sub(last_visit_ms);
    if age <= MS_4_HOURS {
        100
    } else if age <= MS_1_DAY {
        75
    } else if age <= MS_7_DAYS {
        50
    } else if age <= MS_30_DAYS {
        25
    } else if age <= MS_90_DAYS {
        12
    } else {
        5
    }
}

/// Computes integer frecency combining visit/typed frequency, recency decay, and bookmark bonus.
pub fn compute_frecency(
    visit_count: u32,
    typed_count: u32,
    last_visit_ms: u64,
    is_bookmarked: bool,
    now_ms: u64,
) -> u32 {
    let base_visits = visit_count.min(10_000) * 10 + typed_count.min(10_000) * 25;
    let weight = recency_weight(last_visit_ms, now_ms);
    let visit_frecency = (base_visits as u64 * weight as u64 / 100) as u32;
    let bookmark_bonus = if is_bookmarked { 40 } else { 0 };
    visit_frecency.saturating_add(bookmark_bonus)
}

/// Omnibox index combining bookmarks and visit history with recency-weighted frecency
/// scoring and prefix/fuzzy title+URL+tag ranking.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OmniboxIndex {
    history: Vec<HistoryEntry>,
    bookmarks: Vec<IndexedBookmark>,
}

impl OmniboxIndex {
    /// Creates an empty omnibox index.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an omnibox index pre-populated from a [`BookmarkStore`].
    pub fn from_bookmarks(store: &BookmarkStore) -> Self {
        let mut index = Self::new();
        index.sync_bookmarks(store);
        index
    }

    /// Synchronizes indexed bookmarks from `store`.
    pub fn sync_bookmarks(&mut self, store: &BookmarkStore) {
        self.bookmarks.clear();
        self.bookmarks.reserve(store.bookmarks.len());
        for bm in &store.bookmarks {
            self.bookmarks.push(IndexedBookmark {
                url: bm.url.clone(),
                title: bm.title.clone(),
                tags: bm.tags.clone(),
                updated_ms: bm.updated_ms,
            });
        }
    }

    /// Records a page visit in history (deduplicated by canonical URL).
    pub fn record_visit(&mut self, url: &str, title: &str, typed: bool, now_ms: u64) {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return;
        }
        let key = normalize_url_key(trimmed);
        if let Some(entry) = self
            .history
            .iter_mut()
            .find(|h| normalize_url_key(&h.url) == key)
        {
            entry.visit_count = entry.visit_count.saturating_add(1);
            if typed {
                entry.typed_count = entry.typed_count.saturating_add(1);
            }
            if now_ms >= entry.last_visit_ms {
                entry.last_visit_ms = now_ms;
            }
            let t = title.trim();
            if !t.is_empty() {
                entry.title = String::from(t);
            }
        } else {
            let t = title.trim();
            self.history.push(HistoryEntry {
                url: String::from(trimmed),
                title: if t.is_empty() {
                    String::from(trimmed)
                } else {
                    String::from(t)
                },
                visit_count: 1,
                typed_count: if typed { 1 } else { 0 },
                last_visit_ms: now_ms,
            });
        }
    }

    /// Returns all recorded history entries.
    pub fn history(&self) -> &[HistoryEntry] {
        &self.history
    }

    /// Clears visit history (preserving indexed bookmarks).
    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    /// Returns up to `limit` ranked omnibox suggestions for `query` at timestamp `now_ms`.
    pub fn suggest(&self, query: &str, now_ms: u64, limit: usize) -> Vec<OmniboxSuggestion> {
        if limit == 0 {
            return Vec::new();
        }

        // Merge bookmarks and history by canonical URL key.
        struct Candidate<'a> {
            key: String,
            url: &'a str,
            title: &'a str,
            tags: &'a [String],
            visit_count: u32,
            typed_count: u32,
            last_visit_ms: u64,
            is_bookmarked: bool,
            has_history: bool,
        }

        let mut candidates: Vec<Candidate<'_>> =
            Vec::with_capacity(self.bookmarks.len() + self.history.len());

        for bm in &self.bookmarks {
            let key = normalize_url_key(&bm.url);
            candidates.push(Candidate {
                key,
                url: bm.url.as_str(),
                title: bm.title.as_str(),
                tags: &bm.tags,
                visit_count: 0,
                typed_count: 0,
                last_visit_ms: bm.updated_ms,
                is_bookmarked: true,
                has_history: false,
            });
        }

        for h in &self.history {
            let key = normalize_url_key(&h.url);
            if let Some(existing) = candidates.iter_mut().find(|c| c.key == key) {
                existing.visit_count = h.visit_count;
                existing.typed_count = h.typed_count;
                existing.last_visit_ms = h.last_visit_ms;
                existing.has_history = true;
                if existing.title.is_empty() && !h.title.is_empty() {
                    existing.title = h.title.as_str();
                }
            } else {
                candidates.push(Candidate {
                    key,
                    url: h.url.as_str(),
                    title: h.title.as_str(),
                    tags: &[],
                    visit_count: h.visit_count,
                    typed_count: h.typed_count,
                    last_visit_ms: h.last_visit_ms,
                    is_bookmarked: false,
                    has_history: true,
                });
            }
        }

        let tokens: Vec<String> = query
            .split_whitespace()
            .map(|t| t.to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect();

        let mut scored: Vec<OmniboxSuggestion> = Vec::new();
        for c in candidates {
            let frecency = compute_frecency(
                c.visit_count,
                c.typed_count,
                c.last_visit_ms,
                c.is_bookmarked,
                now_ms,
            );

            let total_score = if tokens.is_empty() {
                frecency as i64
            } else {
                let Some(match_score) = score_tokens(&tokens, c.title, c.url, c.tags) else {
                    continue;
                };
                match_score * 10 + frecency as i64
            };

            let source = match (c.is_bookmarked, c.has_history) {
                (true, true) => OmniboxSource::BookmarkAndHistory,
                (true, false) => OmniboxSource::Bookmark,
                (false, _) => OmniboxSource::History,
            };

            scored.push(OmniboxSuggestion {
                url: String::from(c.url),
                title: String::from(c.title),
                tags: c.tags.to_vec(),
                source,
                score: total_score,
                frecency,
                is_bookmarked: c.is_bookmarked,
            });
        }

        scored.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| b.frecency.cmp(&a.frecency))
                .then_with(|| a.url.cmp(&b.url))
        });
        scored.truncate(limit);
        scored
    }
}

fn strip_url_prefix(url_lower: &str) -> &str {
    let s = url_lower
        .strip_prefix("https://")
        .or_else(|| url_lower.strip_prefix("http://"))
        .unwrap_or(url_lower);
    s.strip_prefix("www.").unwrap_or(s)
}

fn score_tokens(tokens: &[String], title: &str, url: &str, tags: &[String]) -> Option<i64> {
    let title_lower = title.to_ascii_lowercase();
    let url_lower = url.to_ascii_lowercase();
    let host_and_path = strip_url_prefix(&url_lower);

    let mut total = 0i64;
    for tok in tokens {
        let mut best: Option<i64> = None;
        let mut consider = |val: Option<i64>| {
            if let Some(v) = val {
                best = Some(best.map_or(v, |cur| cur.max(v)));
            }
        };

        let title_score = score_field(&title_lower, tok, 1000, 700, 460);
        let host_score = score_field(host_and_path, tok, 950, 650, 420);
        let url_score = score_field(&url_lower, tok, 880, 600, 380);
        consider(title_score);
        consider(host_score);
        consider(url_score);

        for tag in tags {
            if tag == tok {
                consider(Some(680));
            } else if tag.starts_with(tok.as_str()) {
                consider(Some(500));
            } else if tag.contains(tok.as_str()) {
                consider(Some(360));
            }
        }

        // Bonus when both title and host prefix match the token (e.g. "rust" -> rust-lang.org).
        if title_score.is_some() && host_and_path.starts_with(tok.as_str()) {
            if let Some(b) = best.as_mut() {
                *b += 150;
            }
        }

        total += best?;
    }
    Some(total)
}

fn is_word_boundary(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'-' | b'_' | b'/' | b'.' | b':' | b'?' | b'&' | b'=' | b'#'
    )
}

fn score_field(
    haystack: &str,
    needle: &str,
    prefix_score: i64,
    boundary_score: i64,
    substring_score: i64,
) -> Option<i64> {
    if needle.is_empty() || haystack.is_empty() {
        return None;
    }
    if haystack.starts_with(needle) {
        return Some(prefix_score);
    }
    if let Some(pos) = haystack.find(needle) {
        let at_boundary = pos == 0 || is_word_boundary(haystack.as_bytes()[pos - 1]);
        let base = if at_boundary {
            boundary_score
        } else {
            substring_score
        };
        let pos_penalty = (pos as i64).min(60);
        return Some(base - pos_penalty);
    }
    fuzzy_subsequence_score(haystack, needle)
}

/// Ordered fuzzy subsequence match with consecutive-run and word-boundary bonuses.
fn fuzzy_subsequence_score(haystack: &str, needle: &str) -> Option<i64> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() || n.is_empty() {
        return None;
    }
    let mut hi = 0usize;
    let mut prev_match: Option<usize> = None;
    let mut score = 140i64;
    let mut total_gaps = 0i64;

    for &nc in n {
        let mut found = None;
        while hi < h.len() {
            if h[hi] == nc {
                found = Some(hi);
                hi += 1;
                break;
            }
            hi += 1;
        }
        let pos = found?;
        if let Some(prev) = prev_match {
            if pos == prev + 1 {
                score += 24;
            } else {
                total_gaps += (pos - prev - 1) as i64;
            }
        }
        if pos == 0 || is_word_boundary(h[pos - 1]) {
            score += 20;
        }
        prev_match = Some(pos);
    }

    let final_score = (score - total_gaps.min(100)).max(20);
    Some(final_score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hierarchical_folders_tags_and_url_dedup() {
        let mut store = BookmarkStore::new();
        let dev = store.create_folder(ROOT_FOLDER_ID, "Dev", 100).unwrap();
        let rust = store.create_folder(dev, "Rust", 110).unwrap();
        let docs = store.create_folder(rust, "Docs", 120).unwrap();

        assert_eq!(store.folder_path(docs), vec!["Bookmarks", "Dev", "Rust", "Docs"]);
        // Cycle detection: cannot move Dev under Docs.
        assert_eq!(store.move_folder(dev, docs), Err(BookmarkError::CycleDetected));
        assert_eq!(
            store.remove_folder(ROOT_FOLDER_ID, true),
            Err(BookmarkError::CannotRemoveRoot)
        );

        let id1 = store
            .add_bookmark(
                rust,
                "https://Doc.Rust-Lang.org:443/std/",
                "Rust Std",
                &["Rust", "reference"],
                200,
            )
            .unwrap();
        // Same canonical URL (case/default port normalized) deduplicates and merges tags.
        let id2 = store
            .add_bookmark(
                docs,
                "https://doc.rust-lang.org/std/",
                "Rust Standard Library",
                &["stdlib", "rust"],
                300,
            )
            .unwrap();
        assert_eq!(id1, id2);
        assert_eq!(store.len(), 1);
        let bm = store.bookmark(id1).unwrap();
        assert_eq!(bm.folder_id, docs);
        assert_eq!(bm.title, "Rust Standard Library");
        assert_eq!(bm.tags, vec!["reference", "rust", "stdlib"]);
        assert_eq!(store.bookmarks_in_subtree(dev).len(), 1);
        assert_eq!(store.bookmarks_with_tag("STDLIB").len(), 1);

        // Non-recursive remove reparents bookmarks to parent folder.
        store.remove_folder(docs, false).unwrap();
        assert_eq!(store.bookmark(id1).unwrap().folder_id, rust);
    }

    #[test]
    fn json_export_and_import_roundtrip_with_escaping_and_dedup() {
        let mut store = BookmarkStore::new();
        let work = store
            .create_folder(ROOT_FOLDER_ID, "Work \"Q4\" \\ Notes", 10)
            .unwrap();
        store
            .add_bookmark(
                work,
                "https://example.com/a?x=1&y=2",
                "Line1\nLine2 \"Quoted\"",
                &["docs", "pinned"],
                20,
            )
            .unwrap();
        store
            .add_bookmark(
                ROOT_FOLDER_ID,
                "https://sexos.dev/",
                "SexOS Home",
                &["os"],
                30,
            )
            .unwrap();

        let json = store.export_json();
        let restored = BookmarkStore::import_json(&json).unwrap();
        assert_eq!(restored.folders().len(), store.folders().len());
        assert_eq!(restored.len(), 2);
        assert_eq!(
            restored.folder(work).unwrap().name,
            "Work \"Q4\" \\ Notes"
        );
        let bm = restored.find_by_url("https://example.com/a?x=1&y=2").unwrap();
        assert_eq!(bm.title, "Line1\nLine2 \"Quoted\"");
        assert_eq!(bm.tags, vec!["docs", "pinned"]);

        // Importing JSON with duplicate URLs collapses them and preserves merged tags.
        let dup_json = r#"{"version":1,"folders":[],"bookmarks":[
            {"id":1,"folder_id":0,"url":"https://Example.com/","title":"Old","tags":["a"],"created_ms":1,"updated_ms":1},
            {"id":2,"folder_id":0,"url":"https://example.com","title":"New","tags":["b"],"created_ms":2,"updated_ms":5}
        ]}"#;
        let deduped = BookmarkStore::import_json(dup_json).unwrap();
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped.bookmarks()[0].title, "New");
        assert_eq!(deduped.bookmarks()[0].tags, vec!["a", "b"]);
    }

    #[test]
    fn omnibox_frecency_recency_weighting_and_bookmark_merge() {
        let mut store = BookmarkStore::new();
        store
            .add_bookmark(
                ROOT_FOLDER_ID,
                "https://kernel.org/",
                "The Linux Kernel Archives",
                &["kernel", "c"],
                1_000,
            )
            .unwrap();

        let mut omnibox = OmniboxIndex::from_bookmarks(&store);
        let now = 100 * MS_1_DAY;

        // Stale site visited 60 days ago (5 visits) vs recent site visited 1 hour ago (3 typed visits).
        for _ in 0..5 {
            omnibox.record_visit("https://old.example.com/", "Old Site", false, now - 60 * MS_1_DAY);
        }
        for _ in 0..3 {
            omnibox.record_visit("https://fresh.example.com/", "Fresh Site", true, now - 3_600_000);
        }
        // Bookmark also visited recently -> combined BookmarkAndHistory source.
        omnibox.record_visit("https://kernel.org/", "The Linux Kernel Archives", true, now - 60_000);

        let top = omnibox.suggest("", now, 5);
        assert_eq!(top.len(), 3);
        assert_eq!(top[0].url, "https://fresh.example.com/");
        assert_eq!(top[1].url, "https://kernel.org/");
        assert_eq!(top[1].source, OmniboxSource::BookmarkAndHistory);
        assert!(top[1].is_bookmarked);
        assert_eq!(top[2].url, "https://old.example.com/");
        assert!(top[0].frecency > top[2].frecency);
    }

    #[test]
    fn omnibox_prefix_outscores_fuzzy_and_supports_multi_token_and_tags() {
        let mut store = BookmarkStore::new();
        store
            .add_bookmark(
                ROOT_FOLDER_ID,
                "https://docs.rs/alloc",
                "Rust Allocator Reference",
                &["rust", "memory"],
                100,
            )
            .unwrap();
        store
            .add_bookmark(
                ROOT_FOLDER_ID,
                "https://example.com/archive/r_u_s_t_notes",
                "Random Unrelated Stuff Table",
                &["misc"],
                100,
            )
            .unwrap();

        let mut omnibox = OmniboxIndex::from_bookmarks(&store);
        let now = 500_000;
        omnibox.record_visit("https://rust-lang.org/", "Rust Programming Language", true, now - 1000);

        // Prefix match ("rust") must rank above fuzzy subsequence ("Random Unrelated Stuff Table").
        let res = omnibox.suggest("rust", now, 5);
        assert_eq!(res.len(), 3);
        assert_eq!(res[0].url, "https://rust-lang.org/");
        assert_eq!(res[1].url, "https://docs.rs/alloc");
        assert_eq!(res[2].url, "https://example.com/archive/r_u_s_t_notes");

        // Multi-token query mixing fuzzy title + tag.
        let tagged = omnibox.suggest("ralloc memory", now, 5);
        assert_eq!(tagged.len(), 1);
        assert_eq!(tagged[0].url, "https://docs.rs/alloc");
    }
}
