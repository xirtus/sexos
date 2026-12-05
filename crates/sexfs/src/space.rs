// SPDX-License-Identifier: GPL-3.0-only
//! Format 2's block maps and free space: extents, the saved free-space map, and the
//! reference counts that let files share data blocks.
//!
//! - Extent: `(file, K_EXT, first file block)` -> first disk block, then a checksum per
//!   block; up to EXT_MAX blocks side by side on disk. Extents of a file never overlap.
//! - Map: `(SPACE, K_MAP, group)` -> GROUP_BLOCKS bits, one per block, set when used
//!   (tree nodes, data, superblocks). Written in the commit itself, from what the commit
//!   leaves used, so a mount reads it instead of walking the tree.
//! - Counts: `(SPACE, K_REF, first block)` -> (len, count): blocks used by `count` >= 2
//!   block maps. A release takes one off; at one the record goes; a block no record
//!   covers is freed by its release (after the commit, as always).
use super::*;

/// (first disk block, blocks) of an extent's value.
pub(crate) fn ext_shape(v: &[u8]) -> Result<(u64, u64)> {
    if v.len() < 16 || (v.len() - 8) % 8 != 0 || v.len() > 8 + 8 * EXT_MAX { return Err(Error::Corrupt); }
    Ok((get_u64(v, 0), ((v.len() - 8) / 8) as u64))
}
/// Index of the first record with key > k.
fn upper_bound(n: &[u8], k: Key) -> usize {
    let (mut lo, mut hi) = (0, count(n));
    while lo < hi {
        let mid = (lo + hi) / 2;
        if key_at(n, mid) <= k { lo = mid + 1 } else { hi = mid }
    }
    lo
}

/// What [`Fs::audit`] found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Audit {
    /// Tree nodes and data blocks the tree names.
    pub nodes: u64,
    pub data: u64,
    /// Blocks marked used that nothing names, and blocks named but marked free.
    pub leaked: u64,
    pub missing: u64,
    /// Blocks whose reference count record is not how many maps name them.
    pub bad_counts: u64,
    /// Blocks named by two maps with no count record, or by a node and something else.
    pub double: u64,
}
impl Audit {
    pub fn clean(&self) -> bool { self.leaked + self.missing + self.bad_counts + self.double == 0 }
}

impl<'a, D: Device> Fs<'a, D> {
    /// The volume's format: 1 (an older system's, until [`Fs::upgrade`]) or 2.
    pub fn version(&self) -> u32 { if self.v2 { VERSION } else { VERSION_1 } }
    /// Turns a format 1 volume into format 2 at the next commit: from then on new data
    /// goes in extents, free space is saved with every commit, and blocks can be shared.
    /// Data already written keeps its per-block records (read and replaced as before).
    /// A system without format 2 can no longer mount the volume after that commit, so
    /// call it only once every system that boots on this disk has format 2.
    /// Returns false when the volume already is format 2.
    pub fn upgrade(&mut self) -> Result<bool> {
        self.check()?;
        if self.v2 { return Ok(false); }
        self.v2 = true;
        self.map_full = true;
        self.shared = false;
        // Like an edit: a rollback forgets it, a commit writes it.
        self.changed = true;
        Ok(true)
    }

    // ---- lookups ----
    /// The last record at or before `k`, with its value in `self.value`.
    fn seek_le(&mut self, k: Key) -> Result<Option<Key>> { let root = self.root; self.seek_le_in(root, k, 0) }
    fn seek_le_in(&mut self, block: u64, k: Key, depth: usize) -> Result<Option<Key>> {
        if depth > MAX_DEPTH { return Err(Error::Corrupt); }
        let i = self.fetch(block)?;
        let n = &self.mem.cache[i];
        if level(n) == 0 {
            let at = upper_bound(n, k);
            if at == 0 { return Ok(None); }
            let found = key_at(n, at - 1);
            let v = val_at(n, at - 1);
            self.value_len = v.len();
            self.value[..v.len()].copy_from_slice(v);
            return Ok(Some(found));
        }
        let start = child_index(n, k);
        // The child the key routes to holds what is at or below it, unless everything
        // there is above it (a separator left low by a removal): then the child before.
        for at in (0..=start).rev() {
            let i = self.fetch(block)?;
            let child = child_at(&self.mem.cache[i], at);
            if let Some(found) = self.seek_le_in(child, k, depth + 1)? { return Ok(Some(found)); }
        }
        Ok(None)
    }
    /// The extent of file `id` holding file block `index`: (first file block, blocks,
    /// first disk block), with its value in `self.value`.
    pub(crate) fn find_ext(&mut self, id: u64, index: u64) -> Result<Option<(u64, u64, u64)>> {
        let Some(k) = self.seek_le(Key { id, kind: K_EXT, off: index })? else { return Ok(None) };
        if k.id != id || k.kind != K_EXT { return Ok(None); }
        let (start, len) = ext_shape(&self.value[..self.value_len])?;
        Ok(if index < k.off + len { Some((k.off, len, start)) } else { None })
    }
    /// Where file block `index` is on disk, and its checksum; None for a hole.
    pub(crate) fn block_at(&mut self, id: u64, index: u64) -> Result<Option<(u64, u64)>> {
        if let Some((off, _, start)) = self.find_ext(id, index)? {
            let j = (index - off) as usize;
            return Ok(Some((start + j as u64, get_u64(&self.value, 8 + 8 * j))));
        }
        if self.get(Key { id, kind: K_BLOCK, off: index })? {
            return Ok(Some((get_u64(&self.value, 0), get_u64(&self.value, 8))));
        }
        Ok(None)
    }
    /// The checksum of a block rewritten where it is (a partial block this transaction
    /// already wrote to a new place).
    pub(crate) fn set_sum(&mut self, id: u64, index: u64, sum: u64) -> Result<()> {
        if let Some((off, _, _)) = self.find_ext(id, index)? {
            let len = self.value_len;
            let mut v = [0u8; VALUE_MAX];
            v[..len].copy_from_slice(&self.value[..len]);
            put_u64(&mut v, 8 + 8 * (index - off) as usize, sum);
            return self.insert(Key { id, kind: K_EXT, off }, &v[..len]);
        }
        let k = Key { id, kind: K_BLOCK, off: index };
        if !self.get(k)? { return Err(Error::Corrupt); }
        let mut v = [0u8; 16];
        put_u64(&mut v, 0, get_u64(&self.value, 0));
        put_u64(&mut v, 8, sum);
        self.insert(k, &v)
    }

    // ---- block maps ----
    /// Takes file blocks `from..to` out of file `id`'s map (extents and per-block records),
    /// releasing their disk blocks.
    pub(crate) fn punch(&mut self, id: u64, from: u64, to: u64) -> Result<()> {
        if from >= to { return Ok(()); }
        let mut v = [0u8; VALUE_MAX];
        // An extent that starts before `from` keeps its head (and its tail past `to`).
        if let Some((off, len, start)) = self.find_ext(id, from)? {
            if off < from {
                let vlen = self.value_len;
                v[..vlen].copy_from_slice(&self.value[..vlen]);
                let end = off + len;
                let head = (from - off) as usize;
                self.insert(Key { id, kind: K_EXT, off }, &v[..8 + 8 * head])?;
                if end > to {
                    let skip = (to - off) as usize;
                    let mut t = [0u8; VALUE_MAX];
                    put_u64(&mut t, 0, start + skip as u64);
                    let tail = (end - to) as usize;
                    t[8..8 + 8 * tail].copy_from_slice(&v[8 + 8 * skip..8 + 8 * (skip + tail)]);
                    self.insert(Key { id, kind: K_EXT, off: to }, &t[..8 + 8 * tail])?;
                }
                self.release_data(start + head as u64, end.min(to) - from)?;
            }
        }
        // Extents that start inside.
        loop {
            let Some(k) = self.seek(Key { id, kind: K_EXT, off: from })? else { break };
            if k.id != id || k.kind != K_EXT || k.off >= to { break; }
            let vlen = self.value_len;
            v[..vlen].copy_from_slice(&self.value[..vlen]);
            let (start, len) = ext_shape(&v[..vlen])?;
            self.remove(k)?;
            let end = k.off + len;
            if end > to {
                let skip = (to - k.off) as usize;
                let tail = (end - to) as usize;
                let mut t = [0u8; VALUE_MAX];
                put_u64(&mut t, 0, start + skip as u64);
                t[8..8 + 8 * tail].copy_from_slice(&v[8 + 8 * skip..8 + 8 * (skip + tail)]);
                self.insert(Key { id, kind: K_EXT, off: to }, &t[..8 + 8 * tail])?;
                self.release_data(start, skip as u64)?;
            } else {
                self.release_data(start, len)?;
            }
        }
        // Per-block records (format 1, and data written before an upgrade).
        loop {
            let Some(k) = self.seek(Key { id, kind: K_BLOCK, off: from })? else { break };
            if k.id != id || k.kind != K_BLOCK || k.off >= to { break; }
            let old = get_u64(&self.value, 0);
            self.remove(k)?;
            self.release_data(old, 1)?;
        }
        Ok(())
    }
    /// File blocks `index..` are now disk blocks `first..`, one per checksum in `sums`
    /// (at most EXT_MAX); what they were before is released. Joins the extent just before
    /// when the disk blocks continue it.
    pub(crate) fn map_run(&mut self, id: u64, index: u64, first: u64, sums: &[u64]) -> Result<()> {
        let n = sums.len();
        if n == 0 { return Ok(()); }
        self.punch(id, index, index + n as u64)?;
        let mut done = 0usize;
        if index > 0 {
            if let Some((off, len, start)) = self.find_ext(id, index - 1)? {
                if off + len == index && start + len == first && (len as usize) < EXT_MAX {
                    let take = (EXT_MAX - len as usize).min(n);
                    let vlen = self.value_len;
                    let mut v = [0u8; VALUE_MAX];
                    v[..vlen].copy_from_slice(&self.value[..vlen]);
                    for j in 0..take { put_u64(&mut v, vlen + 8 * j, sums[j]); }
                    self.insert(Key { id, kind: K_EXT, off }, &v[..vlen + 8 * take])?;
                    done = take;
                }
            }
        }
        while done < n {
            let m = (n - done).min(EXT_MAX);
            let mut v = [0u8; VALUE_MAX];
            put_u64(&mut v, 0, first + done as u64);
            for j in 0..m { put_u64(&mut v, 8 + 8 * j, sums[done + j]); }
            self.insert(Key { id, kind: K_EXT, off: index + done as u64 }, &v[..8 + 8 * m])?;
            done += m;
        }
        Ok(())
    }

    // ---- shared blocks ----
    pub(crate) fn any_shared(&mut self) -> Result<bool> {
        Ok(matches!(self.seek(Key { id: SPACE, kind: K_REF, off: 0 })?, Some(k) if k.id == SPACE && k.kind == K_REF))
    }
    /// One block map lets go of data blocks `start..start + len`: shared ones count down,
    /// the rest are freed once the commit is on disk.
    pub(crate) fn release_data(&mut self, start: u64, len: u64) -> Result<()> {
        if !self.shared {
            for b in start..start + len { self.release(b); }
            return Ok(());
        }
        self.adjust_refs(start, len, false)
    }
    /// One more block map uses data blocks `start..start + len`.
    pub(crate) fn share_blocks(&mut self, start: u64, len: u64) -> Result<()> {
        self.shared = true;
        self.adjust_refs(start, len, true)
    }
    fn put_ref(&mut self, start: u64, len: u64, count: u64) -> Result<()> {
        let mut v = [0u8; 16];
        put_u64(&mut v, 0, len);
        put_u64(&mut v, 8, count);
        self.insert(Key { id: SPACE, kind: K_REF, off: start }, &v)
    }
    fn adjust_refs(&mut self, start: u64, len: u64, add: bool) -> Result<()> {
        let end = start + len;
        let mut at = start;
        while at < end {
            let cover = match self.seek_le(Key { id: SPACE, kind: K_REF, off: at })? {
                Some(k) if k.id == SPACE && k.kind == K_REF => {
                    if self.value_len != 16 { return Err(Error::Corrupt); }
                    let (rl, rc) = (get_u64(&self.value, 0), get_u64(&self.value, 8));
                    if k.off + rl > at { Some((k.off, rl, rc)) } else { None }
                }
                _ => None,
            };
            if let Some((rs, rl, rc)) = cover {
                let (re, stop) = (rs + rl, (rs + rl).min(end));
                let count = if add { rc + 1 } else { rc - 1 };
                self.remove(Key { id: SPACE, kind: K_REF, off: rs })?;
                if rs < at { self.put_ref(rs, at - rs, rc)?; }
                if count >= 2 { self.put_ref(at, stop - at, count)?; }
                if stop < re { self.put_ref(stop, re - stop, rc)?; }
                at = stop;
            } else {
                let next = match self.seek(Key { id: SPACE, kind: K_REF, off: at })? {
                    Some(k) if k.id == SPACE && k.kind == K_REF => k.off,
                    _ => u64::MAX,
                };
                let stop = next.min(end);
                if add {
                    // Join a record of two just before, so a long run stays one record.
                    let joined = match self.seek_le(Key { id: SPACE, kind: K_REF, off: at })? {
                        Some(k) if k.id == SPACE && k.kind == K_REF && self.value_len == 16
                            && k.off + get_u64(&self.value, 0) == at && get_u64(&self.value, 8) == 2 => {
                            let rl = get_u64(&self.value, 0);
                            self.put_ref(k.off, rl + (stop - at), 2)?;
                            true
                        }
                        _ => false,
                    };
                    if !joined { self.put_ref(at, stop - at, 2)?; }
                } else {
                    for b in at..stop { self.release(b); }
                }
                at = stop;
            }
        }
        Ok(())
    }
    /// Lets file `dst` share every block it holds that is byte for byte the block `src`
    /// holds at the same place, so the copy is kept once. What a save that keeps the
    /// version it replaces calls after writing the new one: only the blocks that changed
    /// stay apart. `buf` holds two blocks for the comparison. Returns the blocks shared.
    /// Format 1 shares nothing. Commit after, like any change.
    pub fn share_unchanged(&mut self, dst: u64, src: u64, buf: &mut [u8]) -> Result<u64> {
        self.guarded(|f| {
            if !f.v2 || dst == src || buf.len() < 2 * BLOCK { return Ok(0); }
            let (dk, dsize, _) = f.inode(dst)?;
            let (sk, ssize, _) = f.inode(src)?;
            if dk != Kind::File || sk != Kind::File { return Err(Error::IsDir); }
            let blocks = dsize.min(ssize).div_ceil(BLOCK as u64);
            let (mut index, mut shared) = (0u64, 0u64);
            // A block shared from here on must never be written over in place.
            f.fresh_tail = None;
            while index < blocks {
                let want = (blocks - index).min(EXT_MAX as u64) as usize;
                let mut d = [(0u64, 0u64); EXT_MAX];
                let mut s = [(0u64, 0u64); EXT_MAX];
                let total = f.total;
                let dn = f.walk_blocks(dst, index, want, &mut [], |k, b, sum| { if b >= total { return false; } d[k] = (b, sum); true })?;
                let sn = f.walk_blocks(src, index, want, &mut [], |k, b, sum| { if b >= total { return false; } s[k] = (b, sum); true })?;
                let m = dn.min(sn);
                if m == 0 { index += 1; continue; }
                // Runs of equal blocks whose `src` blocks lie side by side.
                let mut j = 0;
                while j < m {
                    let same = |f: &mut Self, j: usize, buf: &mut [u8]| -> Result<bool> {
                        if d[j].1 != s[j].1 || d[j].0 == s[j].0 { return Ok(false); }
                        let (a, b) = buf[..2 * BLOCK].split_at_mut(BLOCK);
                        f.dev.read_data(d[j].0, a.try_into().unwrap()).map_err(|_| Error::Io)?;
                        f.dev.read_data(s[j].0, b.try_into().unwrap()).map_err(|_| Error::Io)?;
                        Ok(a == b && checksum(b) == s[j].1)
                    };
                    if !same(f, j, buf)? { j += 1; continue; }
                    let mut e = j + 1;
                    while e < m && s[e].0 == s[e - 1].0 + 1 && same(f, e, buf)? { e += 1; }
                    let mut sums = [0u64; EXT_MAX];
                    for k in j..e { sums[k - j] = s[k].1; }
                    f.share_blocks(s[j].0, (e - j) as u64)?;
                    f.map_run(dst, index + j as u64, s[j].0, &sums[..e - j])?;
                    shared += (e - j) as u64;
                    j = e;
                }
                index += m as u64;
            }
            Ok(shared)
        })
    }

    // ---- reading every node after a mount that read only the map ----
    /// Whether every tree node has been read and checked since the mount: a format 1 or
    /// walked mount reads them all; a mount from the saved map leaves them to
    /// [`Fs::scrub_step`].
    pub fn scrubbed(&self) -> bool { self.scrubbed }
    /// Reads and checks the next `leaves` leaves of the tree (and the nodes above them),
    /// what a walked mount did at once: damage shows up now, not when a file is next
    /// read. Returns whether the whole tree has been read. Damage is `Err(Corrupt)`: the
    /// volume is not poisoned (what is whole still works), but its next commit no longer
    /// vouches for the saved map, so the next mount walks the tree and finds it, and the
    /// caller repairs there ([`check::repair`]). Changes nothing else.
    pub fn scrub_step(&mut self, leaves: usize) -> Result<bool> {
        // A poisoned volume is not read on; nothing waits for this to finish.
        if self.poisoned { self.scrubbed = true; return Err(Error::Poisoned); }
        if self.scrubbed { return Ok(true); }
        for _ in 0..leaves {
            let root = self.root;
            let from = self.scrub_from;
            match self.scrub_leaf(root, 0, (None, None), from) {
                Ok(Some(next)) => self.scrub_from = Some(next),
                Ok(None) => { self.scrubbed = true; self.scrub_from = None; return Ok(true); }
                Err(e) => {
                    self.scrubbed = true;
                    if matches!(e, Error::Corrupt | Error::Io) {
                        self.suspect = true;
                        self.changed = true;
                    }
                    return Err(e);
                }
            }
        }
        Ok(false)
    }
    /// Fetches (and so checks) the path to the leaf holding `from`, and that leaf; the key
    /// where the next leaf's range starts, or None after the last leaf.
    fn scrub_leaf(&mut self, block: u64, depth: usize, range: (Option<Key>, Option<Key>), from: Option<Key>) -> Result<Option<Key>> {
        if depth > MAX_DEPTH { return Err(Error::Corrupt); }
        let i = self.fetch(block)?;
        let n = &self.mem.cache[i];
        let c = count(n);
        if OFF_SLOTS + 2 * c > BLOCK { return Err(Error::Corrupt); }
        for at in 0..c {
            let r = rec_at(n, at);
            if r < OFF_SLOTS + 2 * c || r + REC_HEAD > BLOCK || r + REC_HEAD + get_u16(n, r + KEY_BYTES) > BLOCK { return Err(Error::Corrupt); }
        }
        if level(n) == 0 { return Ok(range.1); }
        if c == 0 { return Err(Error::Corrupt); }
        let at = match from { Some(k) => child_index(n, k), None => 0 };
        let (child, inner) = (child_at(n, at), child_range(n, at, range));
        self.scrub_leaf(child, depth + 1, inner, from)
    }

    // ---- the saved free-space map ----
    pub(crate) fn clear_dirty(&mut self) {
        if self.dirty_n > 0 { self.dirty.fill(u32::MAX); }
        self.dirty_n = 0;
        self.last_touch = u32::MAX;
    }
    /// Block `block` changed between used, pending and free: its map group is written
    /// again at the next commit.
    pub(crate) fn touched(&mut self, block: u64) {
        if !self.v2 || self.map_full { return; }
        let g = (block / GROUP_BLOCKS) as u32;
        if g == self.last_touch { return; }
        self.last_touch = g;
        let mut h = (g.wrapping_mul(0x9E37_79B1) >> 22) as usize & (DIRTY - 1);
        loop {
            let s = self.dirty[h];
            if s == g { return; }
            if s == u32::MAX {
                if self.dirty_n >= DIRTY_MAX { self.map_full = true; return; }
                self.dirty[h] = g;
                self.dirty_n += 1;
                return;
            }
            h = (h + 1) & (DIRTY - 1);
        }
    }
    /// Writes the map groups that changed (all of them after an upgrade or a walked
    /// mount). Writing them changes the tree, which moves tree blocks, which changes more
    /// groups: it goes round until a round changes nothing (a few rounds; each tree block
    /// is copied once per commit).
    pub(crate) fn save_map(&mut self) -> Result<()> {
        let groups = self.total.div_ceil(GROUP_BLOCKS);
        for _ in 0..64 {
            if self.map_full {
                self.map_full = false;
                self.clear_dirty();
                for g in 0..groups { self.write_group(g)?; }
                continue;
            }
            if self.dirty_n == 0 { return Ok(()); }
            let batch = self.dirty;
            self.clear_dirty();
            for g in batch { if g != u32::MAX { self.write_group(g as u64)?; } }
        }
        Err(Error::Corrupt)
    }
    fn group_bits(&self, g: u64, j: usize) -> u64 {
        let w = g as usize * GROUP_WORDS + j;
        if w >= self.mem.used.len() { return 0; }
        let mut bits = self.mem.used[w] & !self.mem.pending[w];
        let first = w as u64 * 64;
        if first >= self.total { bits = 0 } else if first + 64 > self.total { bits &= (1u64 << (self.total - first)) - 1; }
        bits
    }
    fn group_value(&self, g: u64, v: &mut [u8; GROUP_WORDS * 8]) -> Option<usize> {
        let (mut any, mut full) = (false, true);
        for j in 0..GROUP_WORDS {
            let bits = self.group_bits(g, j);
            any |= bits != 0;
            full &= bits == u64::MAX;
            put_u64(v, 8 * j, bits);
        }
        if !any { None } else if full { Some(0) } else { Some(v.len()) }
    }
    fn write_group(&mut self, g: u64) -> Result<()> {
        let k = Key { id: SPACE, kind: K_MAP, off: g };
        let mut v = [0u8; GROUP_WORDS * 8];
        let Some(len) = self.group_value(g, &mut v) else {
            if self.get(k)? { self.remove(k)?; }
            return Ok(());
        };
        if self.get(k)? && self.value[..self.value_len] == v[..len] { return Ok(()); }
        self.insert(k, &v[..len])
    }
    /// Free space from the map the last commit saved.
    pub(crate) fn load_map(&mut self) -> Result<()> {
        let words = self.mem.used.len();
        let mut off = 0u64;
        loop {
            let Some(k) = self.seek(Key { id: SPACE, kind: K_MAP, off })? else { break };
            if k.id != SPACE || k.kind != K_MAP { break; }
            let full = self.value_len == 0;
            if !full && self.value_len != GROUP_WORDS * 8 { return Err(Error::Corrupt); }
            for j in 0..GROUP_WORDS {
                let bits = if full { u64::MAX } else { get_u64(&self.value, 8 * j) };
                let w = k.off as usize * GROUP_WORDS + j;
                if bits == 0 { continue; }
                // Nothing past the end of the volume is used.
                let first = w as u64 * 64;
                if w >= words || first >= self.total || (first + 64 > self.total && bits >> (self.total - first) != 0) {
                    return Err(Error::Corrupt);
                }
                self.mem.used[w] |= bits;
            }
            off = k.off + 1;
        }
        // Free = blocks below `total` not marked used.
        let mut used = 0u64;
        for (w, bits) in self.mem.used.iter().enumerate() {
            if (w as u64) * 64 >= self.total { break; }
            used += bits.count_ones() as u64;
        }
        for s in 0..SB_SLOTS { if !bit(self.mem.used, s) { return Err(Error::Corrupt); } }
        self.free = self.total - used;
        Ok(())
    }
    /// The saved map matches free space in memory (just after a commit).
    pub(crate) fn verify_map(&mut self) -> Result<()> {
        let groups = self.total.div_ceil(GROUP_BLOCKS);
        let mut v = [0u8; GROUP_WORDS * 8];
        for g in 0..groups {
            let want = self.group_value(g, &mut v);
            let k = Key { id: SPACE, kind: K_MAP, off: g };
            let have = self.get(k)?;
            match want {
                None if have => return Err(Error::Corrupt),
                None => {}
                Some(len) => if !have || self.value[..self.value_len] != v[..len] { return Err(Error::Corrupt); },
            }
        }
        Ok(())
    }

    /// Recounts everything the tree names, one byte per block in `counts` (at least as long
    /// as the volume), and compares it with free space in memory and the reference counts.
    /// For tests and the checker; call it just after a commit.
    pub fn audit(&mut self, counts: &mut [u8]) -> Result<Audit> {
        let total = self.total as usize;
        if counts.len() < total { return Err(Error::TooBig); }
        counts[..total].fill(0);
        let mut a = Audit::default();
        let root = self.root;
        self.audit_in(root, 0, counts, &mut a)?;
        for s in 0..SB_SLOTS as usize { counts[s] = counts[s].saturating_add(1); }
        // Reference counts: each covered block is named exactly `count` times.
        let mut off = 0u64;
        loop {
            let Some(k) = self.seek(Key { id: SPACE, kind: K_REF, off })? else { break };
            if k.id != SPACE || k.kind != K_REF { break; }
            let (len, count) = (get_u64(&self.value, 0), get_u64(&self.value, 8));
            for b in k.off..(k.off + len).min(self.total) {
                if counts[b as usize] as u64 != count { a.bad_counts += 1; }
                counts[b as usize] = 1;
            }
            off = k.off + 1;
        }
        for b in 0..total {
            let named = counts[b] > 0;
            if counts[b] > 1 { a.double += 1; }
            let used = bit(self.mem.used, b as u64) && !bit(self.mem.pending, b as u64);
            if used && !named { a.leaked += 1; }
            if named && !used { a.missing += 1; }
        }
        Ok(a)
    }
    fn audit_in(&mut self, block: u64, depth: usize, counts: &mut [u8], a: &mut Audit) -> Result<()> {
        if depth > MAX_DEPTH || block >= self.total { return Err(Error::Corrupt); }
        a.nodes += 1;
        // A node is never shared: a second name for it counts as double twice over.
        counts[block as usize] = counts[block as usize].saturating_add(if counts[block as usize] > 0 { 2 } else { 1 });
        let i = self.fetch(block)?;
        let (lvl, c) = (level(&self.mem.cache[i]), count(&self.mem.cache[i]));
        for at in 0..c {
            let i = self.fetch(block)?;
            let n = &self.mem.cache[i];
            if lvl > 0 {
                let child = child_at(n, at);
                self.audit_in(child, depth + 1, counts, a)?;
                continue;
            }
            let k = key_at(n, at);
            let (start, len) = match k.kind {
                K_BLOCK => (get_u64(val_at(n, at), 0), 1),
                K_EXT if k.id != SPACE => ext_shape(val_at(n, at))?,
                _ => continue,
            };
            for b in start..start + len {
                if b >= self.total { return Err(Error::Corrupt); }
                counts[b as usize] = counts[b as usize].saturating_add(1);
                a.data += 1;
            }
        }
        Ok(())
    }
}
