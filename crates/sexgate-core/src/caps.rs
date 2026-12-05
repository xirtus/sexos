// SPDX-License-Identifier: GPL-3.0-only
//! The `cap://` tokens a session holds, and the checks every file operation passes.
//!
//! Text form (as written in `authorized_keys` `caps="..."`):
//!
//! ```text
//! cap://sexfiles/<path>?ops=<letters>[&exp=<unix seconds>]
//! ```
//!
//! `sexfiles` is this machine's file service; `<path>` is a folder (or file) and covers
//! everything below it. Letters are X9's: `r` read/list, `w` write, `c` create,
//! `d` delete/rename. Anything else, or a malformed token, is refused when the file is
//! read, so a typo never widens access. Other services (`cap://sexctl/...`) are kept
//! for the daemons that understand them and grant nothing here.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ops(u8);

impl Ops {
    pub const R: Ops = Ops(1);
    pub const W: Ops = Ops(2);
    pub const C: Ops = Ops(4);
    pub const D: Ops = Ops(8);
    pub const NONE: Ops = Ops(0);
    pub fn parse(letters: &str) -> Option<Ops> {
        let mut v = 0u8;
        for ch in letters.chars() {
            let bit = match ch { 'r' => 1, 'w' => 2, 'c' => 4, 'd' => 8, _ => return None };
            if v & bit != 0 { return None; }
            v |= bit;
        }
        Some(Ops(v))
    }
    pub fn union(self, o: Ops) -> Ops { Ops(self.0 | o.0) }
    pub fn contains(self, o: Ops) -> bool { self.0 & o.0 == o.0 }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileCap { pub prefix: String, pub ops: Ops, pub expires: Option<u64> }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CapSet { pub files: Vec<FileCap>, pub other: Vec<String> }

/// Normalises a path: absolute, no `.`/`..`/empty segments. `None` if it tries to climb.
pub fn clean(path: &str) -> Option<String> {
    if path.contains('\0') { return None; }
    let mut out: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg { "" | "." => {}, ".." => return None, s => out.push(s) }
    }
    Some(format!("/{}", out.join("/")))
}

fn within(path: &str, prefix: &str) -> bool {
    prefix == "/" || path == prefix || (path.starts_with(prefix) && path.as_bytes().get(prefix.len()) == Some(&b'/'))
}

impl CapSet {
    /// Reads the caps of an authorized key. Errors name the first bad token.
    pub fn parse(tokens: &[String]) -> Result<CapSet, String> {
        let mut set = CapSet::default();
        for t in tokens {
            let rest = t.strip_prefix("cap://").ok_or_else(|| format!("not a cap:// token: {t}"))?;
            let Some(rest) = rest.strip_prefix("sexfiles/") else { set.other.push(t.clone()); continue };
            let (path, query) = rest.split_once('?').ok_or_else(|| format!("{t}: missing ?ops="))?;
            let prefix = clean(path).ok_or_else(|| format!("{t}: bad path"))?;
            let (mut ops, mut expires) = (None, None);
            for kv in query.split('&') {
                match kv.split_once('=') {
                    Some(("ops", v)) if ops.is_none() => ops = Some(Ops::parse(v).ok_or_else(|| format!("{t}: bad ops"))?),
                    Some(("exp", v)) if expires.is_none() => expires = Some(v.parse().map_err(|_| format!("{t}: bad exp"))?),
                    _ => return Err(format!("{t}: unknown or repeated field {kv}")),
                }
            }
            set.files.push(FileCap { prefix, ops: ops.ok_or_else(|| format!("{t}: missing ops"))?, expires });
        }
        Ok(set)
    }

    /// Rights over `path` at `now` (unix seconds): the union of every live cap covering it.
    pub fn ops_at(&self, path: &str, now: u64) -> Ops {
        self.files.iter().filter(|c| c.expires.is_none_or(|e| now <= e) && within(path, &c.prefix)).fold(Ops::NONE, |a, c| a.union(c.ops))
    }

    pub fn allows(&self, path: &str, need: Ops, now: u64) -> bool { self.ops_at(path, now).contains(need) }

    /// Where a session starts: the first file cap's folder.
    pub fn home(&self) -> String { self.files.first().map_or_else(|| "/".into(), |c| c.prefix.clone()) }

    /// Is `path` an ancestor of a granted folder (so it may be listed to reach it)?
    pub fn leads_to_grant(&self, path: &str, now: u64) -> bool {
        self.files.iter().any(|c| c.expires.is_none_or(|e| now <= e) && within(&c.prefix, path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn caps(t: &[&str]) -> Result<CapSet, String> { CapSet::parse(&t.iter().map(|s| s.to_string()).collect::<Vec<_>>()) }

    #[test]
    fn parses_and_checks() {
        let c = caps(&["cap://sexfiles/zima/backups?ops=rw", "cap://sexfiles/pub?ops=r&exp=100", "cap://sexctl/pods/edge?ops=restart"]).unwrap();
        assert_eq!(c.other, ["cap://sexctl/pods/edge?ops=restart"]);
        assert!(c.allows("/zima/backups/x/y", Ops::W, 0));
        assert!(!c.allows("/zima/backups2", Ops::R, 0));
        assert!(!c.allows("/zima", Ops::R, 0));
        assert!(c.allows("/pub/a", Ops::R, 100));
        assert!(!c.allows("/pub/a", Ops::R, 101), "expired");
        assert!(!c.allows("/zima/backups/f", Ops::D, 0));
        assert_eq!(c.home(), "/zima/backups");
        assert!(c.leads_to_grant("/zima", 0) && c.leads_to_grant("/", 0) && !c.leads_to_grant("/etc", 0));
    }

    #[test]
    fn refuses_anything_odd() {
        for bad in ["cap://sexfiles/a?ops=rx", "cap://sexfiles/a?ops=rr", "cap://sexfiles/a", "cap://sexfiles/../a?ops=r", "cap://sexfiles/a?ops=r&ops=w", "cap://sexfiles/a?ops=r&root=1", "/etc"] {
            assert!(caps(&[bad]).is_err(), "{bad}");
        }
        assert_eq!(clean("/a/./b//c"), Some("/a/b/c".into()));
        assert_eq!(clean("a/../b"), None);
    }
}
