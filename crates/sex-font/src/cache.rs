// SPDX-License-Identifier: GPL-3.0-only
//! Glyph bitmaps drawn once and kept: a fixed open-addressed table over a byte arena
//! with in-place LRU compaction and a 4-bank direct-mapped ASCII fast lookup table.
//!
//! - Printable ASCII (`0x20..=0x7F`, `phase == 0`) hits in O(1) via direct array indexing
//!   with zero hashing or probing for up to 4 active `(font, size, w, h)` cuts (e.g.
//!   regular, bold, italic, bold-italic).
//! - When the arena or table fills, the hottest ~50% of glyphs by recency are compacted
//!   in-place via ascending-offset `copy_within` and open-addressed backward-shift deletion
//!   (no heap allocation, no full-cache frame spikes).

/// What identifies one drawn bitmap. `size` and `phase` are whatever the caller's
/// layout needs (pixel size, subpixel offset); `w` x `h` is the bitmap.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Key {
    pub font: u8,
    pub scalar: u32,
    pub size: u16,
    pub phase: u8,
    pub w: u8,
    pub h: u8,
}

impl Key {
    fn pack(self) -> u64 {
        // Bit 63 marks an occupied slot, so an empty slot is 0.
        1 << 63
            | (self.font as u64 & 0x7f) << 56
            | (self.scalar as u64 & 0x1f_ffff) << 35
            | (self.size as u64 & 0x7ff) << 24
            | (self.phase as u64) << 16
            | (self.w as u64) << 8
            | self.h as u64
    }

    #[inline]
    fn ascii_bank_tag(self) -> u32 {
        // Non-zero tag packing (font, size, w, h) for phase == 0 printable ASCII.
        1 << 31
            | (self.font as u32 & 0x7f) << 24
            | (self.size as u32 & 0xff) << 16
            | (self.w as u32) << 8
            | self.h as u32
    }
}

#[inline]
fn packed_len(packed: u64) -> usize {
    let w = ((packed >> 8) & 0xff) as usize;
    let h = (packed & 0xff) as usize;
    w * h
}

const ABSENT: u32 = u32::MAX;
const ASCII_BANKS: usize = 4;
const ASCII_LEN: usize = 96; // 0x20..=0x7F

pub struct GlyphCache<const SLOTS: usize, const BYTES: usize> {
    keys: [u64; SLOTS],
    offsets: [u32; SLOTS],
    /// Monotonic access stamp per slot (0 = unused/evicted).
    last_used: [u32; SLOTS],
    /// Occupied slot indices in insertion order (= strictly ascending arena offset order).
    order: [u16; SLOTS],
    /// Reverse index: `order[order_pos[slot]] == slot` for every occupied `slot`.
    order_pos: [u16; SLOTS],
    order_len: usize,
    /// Direct-mapped O(1) lookup banks for printable ASCII (`0x20..=0x7F`, `phase == 0`).
    /// Each entry stores `slot + 1`, or `0` when absent.
    ascii_tags: [u32; ASCII_BANKS],
    ascii_lut: [[u16; ASCII_LEN]; ASCII_BANKS],
    ascii_next_bank: u8,
    arena: [u8; BYTES],
    used: usize,
    count: usize,
    stamp: u32,
    /// How many times the cache has compacted/evicted entries, for diagnostics.
    pub resets: u32,
    /// Total entries evicted across compactions.
    pub evictions: u32,
    /// Cache hit counter.
    pub hits: u64,
    /// Cache miss counter.
    pub misses: u64,
}

impl<const SLOTS: usize, const BYTES: usize> GlyphCache<SLOTS, BYTES> {
    pub const fn new() -> Self {
        Self {
            keys: [0; SLOTS],
            offsets: [0; SLOTS],
            last_used: [0; SLOTS],
            order: [0; SLOTS],
            order_pos: [0; SLOTS],
            order_len: 0,
            ascii_tags: [0; ASCII_BANKS],
            ascii_lut: [[0; ASCII_LEN]; ASCII_BANKS],
            ascii_next_bank: 0,
            arena: [0; BYTES],
            used: 0,
            count: 0,
            stamp: 0,
            resets: 0,
            evictions: 0,
            hits: 0,
            misses: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn clear(&mut self) {
        self.keys.fill(0);
        self.last_used.fill(0);
        self.order_len = 0;
        self.ascii_tags = [0; ASCII_BANKS];
        self.ascii_lut = [[0; ASCII_LEN]; ASCII_BANKS];
        self.used = 0;
        self.count = 0;
    }

    #[inline]
    fn home_slot(packed: u64) -> usize {
        // Fibonacci hashing spreads neighbouring scalars and sizes over the table.
        (packed.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize % SLOTS
    }

    #[inline]
    fn slot(&self, packed: u64) -> (usize, bool) {
        let mut i = Self::home_slot(packed);
        loop {
            if self.keys[i] == packed {
                return (i, true);
            }
            if self.keys[i] == 0 {
                return (i, false);
            }
            i = (i + 1) % SLOTS;
        }
    }

    #[inline]
    fn next_stamp(&mut self) -> u32 {
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            // Rebase stamps on u32 wraparound so 0 stays reserved for empty slots.
            for s in self.last_used.iter_mut() {
                if *s != 0 {
                    *s = 1;
                }
            }
            self.stamp = 2;
        }
        self.stamp
    }

    #[inline]
    fn ascii_index(key: Key) -> Option<(u32, usize)> {
        if key.phase == 0
            && (0x20..=0x7F).contains(&key.scalar)
            && key.size <= 0xff
            && SLOTS <= u16::MAX as usize
        {
            Some((key.ascii_bank_tag(), (key.scalar - 0x20) as usize))
        } else {
            None
        }
    }

    #[inline]
    fn bind_ascii(&mut self, tag: u32, idx: usize, slot: usize) {
        for b in 0..ASCII_BANKS {
            if self.ascii_tags[b] == tag {
                self.ascii_lut[b][idx] = (slot + 1) as u16;
                return;
            }
        }
        let b = (self.ascii_next_bank as usize) % ASCII_BANKS;
        self.ascii_next_bank = self.ascii_next_bank.wrapping_add(1);
        self.ascii_tags[b] = tag;
        self.ascii_lut[b].fill(0);
        self.ascii_lut[b][idx] = (slot + 1) as u16;
    }

    /// Deletes occupied `slot` from the open-addressed table using backward-shift deletion,
    /// updating `order` / `order_pos` for any shifted entries.
    fn delete_slot(&mut self, mut hole: usize) {
        self.keys[hole] = 0;
        self.last_used[hole] = 0;
        let mut cur = (hole + 1) % SLOTS;
        while self.keys[cur] != 0 {
            let home = Self::home_slot(self.keys[cur]);
            let dist_cur = (cur + SLOTS - home) % SLOTS;
            let dist_hole = (hole + SLOTS - home) % SLOTS;
            if dist_hole < dist_cur {
                self.keys[hole] = self.keys[cur];
                self.offsets[hole] = self.offsets[cur];
                self.last_used[hole] = self.last_used[cur];
                let op = self.order_pos[cur];
                self.order_pos[hole] = op;
                self.order[op as usize] = hole as u16;
                self.keys[cur] = 0;
                self.last_used[cur] = 0;
                hole = cur;
            }
            cur = (cur + 1) % SLOTS;
        }
    }

    /// Evicts the least-recently-used half of entries and compacts survivors in-place in
    /// ascending arena order so hot glyphs stay cached without a full reset spike.
    fn compact_lru(&mut self, needed_bytes: usize) {
        let old_len = self.order_len;
        self.resets = self.resets.wrapping_add(1);
        self.ascii_tags = [0; ASCII_BANKS];
        self.ascii_lut = [[0; ASCII_LEN]; ASCII_BANKS];

        let target_bytes = BYTES.saturating_sub(needed_bytes).min(BYTES / 2);
        let target_slots = (SLOTS * 3 / 8).max(1).min(SLOTS.saturating_sub(1));

        if old_len <= 1 || target_bytes == 0 || SLOTS > u16::MAX as usize {
            self.evictions = self.evictions.wrapping_add(old_len as u32);
            self.clear();
            return;
        }

        let mut min_s = u32::MAX;
        let mut max_s = 0u32;
        for k in 0..old_len {
            let s = self.last_used[self.order[k] as usize];
            if s < min_s {
                min_s = s;
            }
            if s > max_s {
                max_s = s;
            }
        }

        // Binary-search the lowest stamp cutoff whose survivors fit target_bytes & target_slots.
        let mut lo = min_s;
        let mut hi = max_s.saturating_add(1);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let mut kept_slots = 0usize;
            let mut kept_bytes = 0usize;
            for k in 0..old_len {
                let slot = self.order[k] as usize;
                if self.last_used[slot] >= mid {
                    kept_slots += 1;
                    if self.offsets[slot] != ABSENT {
                        kept_bytes += packed_len(self.keys[slot]);
                    }
                }
            }
            if kept_slots <= target_slots && kept_bytes <= target_bytes {
                hi = mid;
            } else {
                lo = mid.saturating_add(1);
            }
        }
        let cutoff = lo;

        let mut write_pos = 0usize;
        let mut write_order = 0usize;
        for k in 0..old_len {
            let slot = self.order[k] as usize;
            if self.last_used[slot] >= cutoff {
                let old_off = self.offsets[slot];
                if old_off != ABSENT {
                    let glen = packed_len(self.keys[slot]);
                    let old_start = old_off as usize;
                    if write_pos != old_start {
                        self.arena.copy_within(old_start..old_start + glen, write_pos);
                    }
                    self.offsets[slot] = write_pos as u32;
                    write_pos += glen;
                }
                self.order[write_order] = slot as u16;
                self.order_pos[slot] = write_order as u16;
                write_order += 1;
            } else {
                self.delete_slot(slot);
            }
        }
        self.evictions = self.evictions.wrapping_add((old_len - write_order) as u32);
        self.order_len = write_order;
        self.count = write_order;
        self.used = write_pos;
    }

    /// The bitmap for `key`, drawing it with `draw` on first use. `draw` fills the
    /// `w * h` bytes it is given and returns `false` when there is no such glyph,
    /// which is remembered too. `None` means no glyph (or a bitmap too big to keep).
    pub fn get(&mut self, key: Key, draw: impl FnOnce(&mut [u8]) -> bool) -> Option<&[u8]> {
        let len = key.w as usize * key.h as usize;

        // O(1) direct-mapped ASCII fast path (no hashing, no probing).
        if let Some((tag, idx)) = Self::ascii_index(key) {
            for b in 0..ASCII_BANKS {
                if self.ascii_tags[b] == tag {
                    let entry = self.ascii_lut[b][idx];
                    if entry != 0 {
                        let slot = (entry - 1) as usize;
                        let stamp = self.next_stamp();
                        self.last_used[slot] = stamp;
                        self.hits += 1;
                        let start = self.offsets[slot];
                        return (start != ABSENT).then(|| &self.arena[start as usize..start as usize + len]);
                    }
                    break;
                }
            }
        }

        let packed = key.pack();
        let (mut i, found) = self.slot(packed);
        if found {
            let stamp = self.next_stamp();
            self.last_used[i] = stamp;
            self.hits += 1;
            if let Some((tag, idx)) = Self::ascii_index(key) {
                self.bind_ascii(tag, idx, i);
            }
            let start = self.offsets[i];
            return (start != ABSENT).then(|| &self.arena[start as usize..start as usize + len]);
        }

        self.misses += 1;
        if len > BYTES {
            return None;
        }
        // Keep the table at most three quarters full so probes stay short.
        if self.used + len > BYTES || (self.count + 1) * 4 > SLOTS * 3 {
            self.compact_lru(len);
            if self.used + len > BYTES || (self.count + 1) * 4 > SLOTS * 3 {
                self.clear();
            }
            i = self.slot(packed).0;
        }
        let start = self.used;
        let drawn = draw(&mut self.arena[start..start + len]);
        let stamp = self.next_stamp();
        self.keys[i] = packed;
        self.last_used[i] = stamp;
        if SLOTS <= u16::MAX as usize {
            self.order[self.order_len] = i as u16;
            self.order_pos[i] = self.order_len as u16;
            self.order_len += 1;
        }
        self.count += 1;
        if drawn {
            self.offsets[i] = start as u32;
            self.used += len;
        } else {
            self.offsets[i] = ABSENT;
        }
        if let Some((tag, idx)) = Self::ascii_index(key) {
            self.bind_ascii(tag, idx, i);
        }
        let start = self.offsets[i];
        (start != ABSENT).then(|| &self.arena[start as usize..start as usize + len])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(scalar: u32) -> Key {
        Key { font: 1, scalar, size: 18, phase: 0, w: 4, h: 4 }
    }

    #[test]
    fn draws_once_and_remembers_missing_glyphs() {
        let mut cache = GlyphCache::<16, 64>::new();
        let mut draws = 0;
        for _ in 0..3 {
            let got = cache.get(key(65), |out| { draws += 1; out.fill(7); true }).map(|b| b.to_vec_len());
            assert_eq!(got, Some(16 * 7));
        }
        assert_eq!(draws, 1);
        assert_eq!(cache.hits, 2);
        assert_eq!(cache.misses, 1);
        assert!(cache.get(key(66), |_| false).is_none());
        assert!(cache.get(key(66), |_| panic!("missing glyph redrawn")).is_none());
    }

    #[test]
    fn full_arena_resets_and_keeps_answering() {
        let mut cache = GlyphCache::<16, 64>::new();
        for scalar in 0..40u32 {
            let b = cache.get(key(scalar), |out| { out.fill(scalar as u8); true }).unwrap();
            assert!(b.iter().all(|v| *v == scalar as u8));
        }
        assert!(cache.resets > 0);
        assert!(cache.evictions > 0);
    }

    #[test]
    fn lru_compaction_keeps_hot_glyphs_and_evicts_cold_ones() {
        // Arena fits 4 glyphs of 4x4 (16 bytes each).
        let mut cache = GlyphCache::<16, 64>::new();
        for s in [b'A', b'B', b'C', b'D'] {
            let b = cache.get(key(s as u32), |out| { out.fill(s); true }).unwrap();
            assert_eq!(b[0], s);
        }
        // Touch 'A' and 'B' so they become the hottest glyphs (C and D are cold).
        assert_eq!(cache.get(key(b'A' as u32), |_| panic!("A should hit")).unwrap()[0], b'A');
        assert_eq!(cache.get(key(b'B' as u32), |_| panic!("B should hit")).unwrap()[0], b'B');

        // Insert 'E': triggers LRU compaction keeping A & B, evicting C & D.
        let e = cache.get(key(b'E' as u32), |out| { out.fill(b'E'); true }).unwrap();
        assert_eq!(e[0], b'E');
        assert_eq!(cache.resets, 1);

        // Hot glyphs A and B must still be cached with intact bitmaps (no redraw!).
        let a = cache.get(key(b'A' as u32), |_| panic!("hot glyph A was evicted")).unwrap();
        assert!(a.iter().all(|&v| v == b'A'));
        let b = cache.get(key(b'B' as u32), |_| panic!("hot glyph B was evicted")).unwrap();
        assert!(b.iter().all(|&v| v == b'B'));
    }

    #[test]
    fn ascii_lut_handles_four_styles_simultaneously() {
        let mut cache = GlyphCache::<64, 1024>::new();
        let mut draws = 0usize;
        for font in 1..=4u8 {
            for ch in [b'a', b'z', b'0', b'~'] {
                let k = Key { font, scalar: ch as u32, size: 16, phase: 0, w: 2, h: 2 };
                let got = cache.get(k, |out| { draws += 1; out.fill(font * 10 + ch % 10); true }).unwrap();
                assert_eq!(got[0], font * 10 + ch % 10);
            }
        }
        assert_eq!(draws, 16);
        // Second pass must hit the 4-bank ASCII LUT with zero redraws.
        for font in 1..=4u8 {
            for ch in [b'a', b'z', b'0', b'~'] {
                let k = Key { font, scalar: ch as u32, size: 16, phase: 0, w: 2, h: 2 };
                let got = cache.get(k, |_| panic!("expected LUT hit")).unwrap();
                assert_eq!(got[0], font * 10 + ch % 10);
            }
        }
        assert_eq!(cache.hits, 16);
    }

    trait Sum { fn to_vec_len(&self) -> u32; }
    impl Sum for [u8] { fn to_vec_len(&self) -> u32 { self.iter().map(|v| *v as u32).sum() } }
}
