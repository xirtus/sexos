// SPDX-License-Identifier: GPL-3.0-only
//! An in-memory `sexgate_core::files::Files` for the sexgate targets that checks the
//! contract every caller must keep: each path it is given is already cleaned
//! (absolute, no `.`/`..`/empty segments, no NUL) and allowed by the session's caps
//! for what is done with it. A call that breaks the contract panics, which is the
//! finding: an SFTP, X9 or shell request reached the files outside its grant.
#![allow(dead_code)]
use sexgate_core::caps::{clean, CapSet, Ops};
use sexgate_core::files::{Files, FsErr, Meta};
use std::collections::BTreeMap;
use std::rc::Rc;

/// The hidden stage folder X9 uploads go through (sexgate_core::x9files::STAGE_DIR).
pub const STAGE: &str = "/.x9-stage";

#[derive(Clone)]
enum Node { Dir, File(Vec<u8>) }

pub struct MemFiles {
    nodes: BTreeMap<String, Node>,
    uploads: BTreeMap<u64, (String, Vec<u8>)>,
    next: u64,
    pub caps: Rc<CapSet>,
    pub now: u64,
    /// Bytes held by unfinished uploads: what a client can make the server keep.
    pub held: usize,
    pub most_held: usize,
}

fn parent(p: &str) -> &str { match p.rfind('/') { Some(0) | None => "/", Some(i) => &p[..i] } }

impl MemFiles {
    /// A tree with a granted folder, a secret beside it and a file in each.
    pub fn new(caps: Rc<CapSet>, now: u64) -> Self {
        let mut nodes = BTreeMap::new();
        for d in ["/", "/zima", "/zima/backups", "/zima/backups/sub", "/zima/other", "/secret", "/pub"] { nodes.insert(d.to_string(), Node::Dir); }
        for (f, b) in [("/zima/backups/old.txt", &b"old"[..]), ("/zima/other/x", b"x"), ("/secret/diary", b"private"), ("/pub/readme", b"hi"), ("/zima/backups/sub/deep", b"deep")] {
            nodes.insert(f.to_string(), Node::File(b.to_vec()));
        }
        Self { nodes, uploads: BTreeMap::new(), next: 1, caps, now, held: 0, most_held: 0 }
    }

    fn check(&self, what: &str, path: &str, need: Option<Ops>) {
        assert_eq!(clean(path).as_deref(), Some(path), "{what}: Files got a path that is not clean: {path:?}");
        if path == STAGE || path.starts_with("/.x9-stage/") { return; }
        match need {
            Some(ops) => assert!(self.caps.allows(path, ops, self.now), "{what} {path:?} without the caps for it"),
            // Looking: the key holds some right over it, or it leads to a granted folder.
            None => assert!(self.caps.ops_at(path, self.now) != Ops::NONE || self.caps.leads_to_grant(path, self.now), "{what} {path:?} is outside every grant"),
        }
    }
    fn meta(n: &Node) -> Meta { match n { Node::Dir => Meta { dir: true, size: 0, mtime: 1 }, Node::File(b) => Meta { dir: false, size: b.len() as u64, mtime: 1 } } }
}

impl Files for MemFiles {
    fn stat(&self, path: &str) -> Result<Meta, FsErr> {
        self.check("stat", path, None);
        self.nodes.get(path).map(Self::meta).ok_or(FsErr::NotFound)
    }
    fn list(&self, path: &str) -> Result<Vec<(String, Meta)>, FsErr> {
        self.check("list", path, None);
        match self.nodes.get(path) { Some(Node::Dir) => {}, Some(_) => return Err(FsErr::Failed), None => return Err(FsErr::NotFound) }
        Ok(self.nodes.iter().filter(|(k, _)| k.as_str() != "/" && parent(k) == path).map(|(k, n)| (k.rsplit('/').next().unwrap().to_string(), Self::meta(n))).collect())
    }
    fn read(&self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, FsErr> {
        self.check("read", path, Some(Ops::R));
        match self.nodes.get(path) {
            Some(Node::File(b)) => { let o = (offset.min(b.len() as u64)) as usize; Ok(b[o..(o + len).min(b.len())].to_vec()) }
            Some(_) => Err(FsErr::Failed),
            None => Err(FsErr::NotFound),
        }
    }
    fn mkdir(&mut self, path: &str) -> Result<(), FsErr> {
        self.check("mkdir", path, Some(Ops::C));
        if self.nodes.contains_key(path) { return Err(FsErr::Exists); }
        if !matches!(self.nodes.get(parent(path)), Some(Node::Dir)) { return Err(FsErr::NotFound); }
        self.nodes.insert(path.to_string(), Node::Dir);
        Ok(())
    }
    fn remove_file(&mut self, path: &str) -> Result<(), FsErr> {
        self.check("remove_file", path, Some(Ops::D));
        match self.nodes.get(path) { Some(Node::File(_)) => { self.nodes.remove(path); Ok(()) }, Some(_) => Err(FsErr::Failed), None => Err(FsErr::NotFound) }
    }
    fn remove_dir(&mut self, path: &str) -> Result<(), FsErr> {
        self.check("remove_dir", path, Some(Ops::D));
        if path == "/" { return Err(FsErr::Denied); }
        match self.nodes.get(path) { Some(Node::Dir) => {}, Some(_) => return Err(FsErr::Failed), None => return Err(FsErr::NotFound) }
        if self.nodes.keys().any(|k| k != path && k.starts_with(path) && k.as_bytes().get(path.len()) == Some(&b'/')) { return Err(FsErr::NotEmpty); }
        self.nodes.remove(path);
        Ok(())
    }
    fn rename(&mut self, from: &str, to: &str, replace: bool) -> Result<(), FsErr> {
        let staged = from.starts_with("/.x9-stage/");
        self.check("rename from", from, if staged { None } else { Some(Ops::D) });
        self.check("rename to", to, Some(Ops::C));
        if from == "/" || to == "/" || to.starts_with(&format!("{from}/")) { return Err(FsErr::Failed); }
        if !self.nodes.contains_key(from) { return Err(FsErr::NotFound); }
        if !matches!(self.nodes.get(parent(to)), Some(Node::Dir)) { return Err(FsErr::NotFound); }
        if let Some(n) = self.nodes.get(to) {
            if !replace { return Err(FsErr::Exists); }
            if matches!(n, Node::Dir) { return Err(FsErr::Failed); }
            assert!(self.caps.allows(to, Ops::D, self.now), "rename replaced {to:?} without d");
        }
        let moved: Vec<(String, Node)> = self.nodes.iter().filter(|(k, _)| *k == from || (k.starts_with(from) && k.as_bytes().get(from.len()) == Some(&b'/'))).map(|(k, n)| (k.clone(), n.clone())).collect();
        for (k, n) in moved { self.nodes.remove(&k); self.nodes.insert(format!("{to}{}", &k[from.len()..]), n); }
        Ok(())
    }
    fn upload_begin(&mut self, path: &str) -> Result<u64, FsErr> {
        let staged = path.starts_with("/.x9-stage/");
        self.check("upload_begin", path, None);
        // A new file needs c (x9 `create` makes an empty one with c alone); filling
        // one needs w as well, and replacing one d (checked at commit).
        if !staged { assert!(self.caps.allows(path, Ops::C, self.now) || self.caps.allows(path, Ops::W.union(Ops::D), self.now), "upload to {path:?} with neither c nor w+d"); }
        if !matches!(self.nodes.get(parent(path)), Some(Node::Dir)) { return Err(FsErr::NotFound); }
        if self.uploads.len() >= 4096 { return Err(FsErr::Failed); }
        let id = self.next; self.next += 1;
        self.uploads.insert(id, (path.to_string(), Vec::new()));
        Ok(id)
    }
    fn upload_append(&mut self, id: u64, data: &[u8]) -> Result<(), FsErr> {
        let u = self.uploads.get_mut(&id).ok_or(FsErr::Failed)?;
        if !data.is_empty() && !u.0.starts_with("/.x9-stage/") { assert!(self.caps.allows(&u.0, Ops::W, self.now), "bytes written to {:?} without w", u.0); }
        u.1.extend_from_slice(data);
        self.held += data.len();
        self.most_held = self.most_held.max(self.held);
        Ok(())
    }
    fn upload_commit(&mut self, id: u64, replace: bool) -> Result<(), FsErr> {
        let (path, bytes) = self.uploads.remove(&id).ok_or(FsErr::Failed)?;
        self.held -= bytes.len();
        match self.nodes.get(&path) {
            Some(Node::Dir) => return Err(FsErr::Failed),
            Some(_) if !replace => return Err(FsErr::Exists),
            Some(_) if !path.starts_with("/.x9-stage/") => assert!(self.caps.allows(&path, Ops::D, self.now), "upload replaced {path:?} without d"),
            _ => {}
        }
        self.nodes.insert(path, Node::File(bytes));
        Ok(())
    }
    fn upload_abort(&mut self, id: u64) {
        if let Some((_, b)) = self.uploads.remove(&id) { self.held -= b.len(); }
    }
}

/// Cap sets the targets pick from by one byte: rw+c+d on a folder, read only, two
/// grants with one expired, write without create, the whole tree read only.
pub fn caps(pick: u8) -> CapSet {
    let t: &[&str] = match pick % 6 {
        0 => &["cap://sexfiles/zima/backups?ops=rwcd"],
        1 => &["cap://sexfiles/zima/backups?ops=r"],
        2 => &["cap://sexfiles/zima/backups?ops=rw&exp=500", "cap://sexfiles/pub?ops=r"],
        3 => &["cap://sexfiles/zima/backups?ops=w", "cap://sexfiles/zima/backups/sub?ops=cd"],
        4 => &["cap://sexfiles/?ops=r"],
        _ => &["cap://sexfiles/zima/backups/sub?ops=rwcd", "cap://sexshell"],
    };
    CapSet::parse(&t.iter().map(|s| s.to_string()).collect::<Vec<_>>()).expect("fixed caps parse")
}

/// Paths the structured targets build requests from: inside, beside, above and
/// climbing out of the grants, relative ones, and odd spellings.
pub const PATHS: &[&str] = &[
    "/zima/backups", "/zima/backups/old.txt", "/zima/backups/new.txt", "/zima/backups/sub", "/zima/backups/sub/deep", "/zima/backups/sub/n",
    "/zima", "/zima/other", "/zima/other/x", "/zima/backupsX", "/zima/backupsX/f", "/secret", "/secret/diary", "/pub", "/pub/readme", "/",
    "old.txt", "new.txt", "sub/deep", "../other/x", "../../secret/diary", "/zima/backups/../../secret/diary", "/zima/backups/./old.txt",
    "//zima//backups//old.txt", "/zima/backups/", ".", "..", "", "/.x9-stage", "/.x9-stage/aa-1", "/zima/backups/\u{0}x", "/share", "/share/zima/backups/old.txt",
];
