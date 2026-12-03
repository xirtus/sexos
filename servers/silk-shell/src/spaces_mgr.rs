// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]`, zero-allocation, host-testable Spaces Manager for Silk Shell.
//!
//! Features:
//! - Up to 16 dynamic Spaces (`MAX_SPACES = 16`)
//! - Custom names (defaults: `"Main"`, `"Code"`, `"Web"`, `"Media"`) with UTF-8-safe
//!   `rename(index, name)`
//! - Dynamic creation (`create`) and safe removal of empty Spaces (`close_empty`)
//! - Reordering (`swap`, `move_space`) that preserves the active Space identity
//! - Per-Space active window counts and urgency flags, exported as `SpacePill`
//!   descriptors for SilkBar's pill strip (`pill_strip`)
//!
//! Host-testable directly with:
//! `rustc --edition 2021 --test servers/silk-shell/src/spaces_mgr.rs -o /tmp/spaces_mgr_test && /tmp/spaces_mgr_test`

#![allow(dead_code)]

/// Maximum number of Spaces supported concurrently.
pub const MAX_SPACES: usize = 16;

/// Maximum UTF-8 byte length of a Space's custom name.
pub const MAX_SPACE_NAME_LEN: usize = 24;

/// Default names for the initial 4 Spaces.
pub const DEFAULT_SPACE_NAMES: [&str; 4] = ["Main", "Code", "Web", "Media"];

/// Error returned by fallible `SpacesManager` operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceError {
    /// Already at `MAX_SPACES` (16).
    CapacityFull,
    /// Space index out of bounds.
    InvalidIndex,
    /// Name was empty or whitespace-only.
    InvalidName,
    /// Cannot close a Space that still contains active windows.
    SpaceNotEmpty,
    /// Cannot close the last remaining Space.
    CannotCloseLastSpace,
}

/// Copy a UTF-8 string into a fixed `[u8; MAX_SPACE_NAME_LEN]` buffer,
/// truncating cleanly on a UTF-8 character boundary.
const fn copy_name_const(src: &[u8]) -> ([u8; MAX_SPACE_NAME_LEN], u8) {
    let mut buf = [0u8; MAX_SPACE_NAME_LEN];
    let len = if src.len() > MAX_SPACE_NAME_LEN {
        MAX_SPACE_NAME_LEN
    } else {
        src.len()
    };
    let mut i = 0;
    while i < len {
        buf[i] = src[i];
        i += 1;
    }
    (buf, len as u8)
}

fn encode_utf8_name(name: &str) -> Result<([u8; MAX_SPACE_NAME_LEN], u8), SpaceError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(SpaceError::InvalidName);
    }
    let bytes = trimmed.as_bytes();
    let mut cut = bytes.len().min(MAX_SPACE_NAME_LEN);
    // Walk back if we landed inside a multi-byte UTF-8 sequence.
    while cut > 0 && !trimmed.is_char_boundary(cut) {
        cut -= 1;
    }
    if cut == 0 {
        return Err(SpaceError::InvalidName);
    }
    let mut buf = [0u8; MAX_SPACE_NAME_LEN];
    buf[..cut].copy_from_slice(&bytes[..cut]);
    Ok((buf, cut as u8))
}

fn format_default_space_name(num: u16) -> ([u8; MAX_SPACE_NAME_LEN], u8) {
    let mut buf = [0u8; MAX_SPACE_NAME_LEN];
    let prefix = b"Space ";
    buf[..prefix.len()].copy_from_slice(prefix);
    let mut len = prefix.len();

    let mut digits = [0u8; 5];
    let mut dlen = 0usize;
    let mut v = num;
    if v == 0 {
        digits[0] = b'0';
        dlen = 1;
    } else {
        while v > 0 && dlen < digits.len() {
            digits[dlen] = b'0' + (v % 10) as u8;
            v /= 10;
            dlen += 1;
        }
    }
    for i in (0..dlen).rev() {
        if len < MAX_SPACE_NAME_LEN {
            buf[len] = digits[i];
            len += 1;
        }
    }
    (buf, len as u8)
}

/// Metadata for a single Space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpaceSlot {
    /// Stable monotonic Space ID (preserved across reorders; never 0 for live slots).
    pub id: u16,
    name_buf: [u8; MAX_SPACE_NAME_LEN],
    name_len: u8,
    /// Number of active windows currently assigned to this Space.
    pub window_count: u16,
    /// Whether this Space has an urgent window needing attention.
    pub urgent: bool,
}

impl SpaceSlot {
    pub const fn empty() -> Self {
        Self {
            id: 0,
            name_buf: [0u8; MAX_SPACE_NAME_LEN],
            name_len: 0,
            window_count: 0,
            urgent: false,
        }
    }

    const fn with_ascii_name(id: u16, name: &[u8]) -> Self {
        let (name_buf, name_len) = copy_name_const(name);
        Self {
            id,
            name_buf,
            name_len,
            window_count: 0,
            urgent: false,
        }
    }

    #[inline]
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name_buf[..self.name_len as usize]).unwrap_or("")
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.window_count == 0
    }
}

/// Compact per-Space pill descriptor for SilkBar's pill strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpacePill {
    pub index: u8,
    pub id: u16,
    pub active: bool,
    pub window_count: u16,
    pub urgent: bool,
    name_buf: [u8; MAX_SPACE_NAME_LEN],
    name_len: u8,
}

impl SpacePill {
    pub const fn empty() -> Self {
        Self {
            index: 0,
            id: 0,
            active: false,
            window_count: 0,
            urgent: false,
            name_buf: [0u8; MAX_SPACE_NAME_LEN],
            name_len: 0,
        }
    }

    #[inline]
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name_buf[..self.name_len as usize]).unwrap_or("")
    }
}

/// Pure `#![no_std]` Spaces manager supporting up to 16 named, reorderable Spaces.
pub struct SpacesManager {
    spaces: [SpaceSlot; MAX_SPACES],
    count: usize,
    active: usize,
    next_id: u16,
}

impl SpacesManager {
    /// Create a manager initialized with the 4 default Spaces (`Main`, `Code`,
    /// `Web`, `Media`). `const fn` for static placement in Silk Shell.
    pub const fn new() -> Self {
        let mut spaces = [SpaceSlot::empty(); MAX_SPACES];
        spaces[0] = SpaceSlot::with_ascii_name(1, b"Main");
        spaces[1] = SpaceSlot::with_ascii_name(2, b"Code");
        spaces[2] = SpaceSlot::with_ascii_name(3, b"Web");
        spaces[3] = SpaceSlot::with_ascii_name(4, b"Media");
        Self {
            spaces,
            count: 4,
            active: 0,
            next_id: 5,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.count
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    #[inline]
    pub fn active_index(&self) -> usize {
        self.active
    }

    #[inline]
    pub fn active_space(&self) -> &SpaceSlot {
        &self.spaces[self.active]
    }

    #[inline]
    pub fn get(&self, index: usize) -> Option<&SpaceSlot> {
        if index < self.count {
            Some(&self.spaces[index])
        } else {
            None
        }
    }

    /// Find a Space's current index by its stable `id`.
    pub fn find_by_id(&self, id: u16) -> Option<usize> {
        for i in 0..self.count {
            if self.spaces[i].id == id {
                return Some(i);
            }
        }
        None
    }

    /// Find a Space's current index by name (ASCII case-insensitive).
    pub fn find_by_name(&self, name: &str) -> Option<usize> {
        for i in 0..self.count {
            if self.spaces[i].name().eq_ignore_ascii_case(name) {
                return Some(i);
            }
        }
        None
    }

    /// Switch the active Space to `index` and clear its urgent flag.
    pub fn switch_to(&mut self, index: usize) -> Result<usize, SpaceError> {
        if index >= self.count {
            return Err(SpaceError::InvalidIndex);
        }
        self.active = index;
        self.spaces[index].urgent = false;
        Ok(index)
    }

    /// Rename the Space at `index`.
    pub fn rename(&mut self, index: usize, new_name: &str) -> Result<(), SpaceError> {
        if index >= self.count {
            return Err(SpaceError::InvalidIndex);
        }
        let (buf, len) = encode_utf8_name(new_name)?;
        self.spaces[index].name_buf = buf;
        self.spaces[index].name_len = len;
        Ok(())
    }

    /// Dynamically create a new empty Space at the end of the strip (up to 16).
    /// When `name` is `None`, auto-generates `"Space <N>"`.
    /// Returns the index of the newly created Space.
    pub fn create(&mut self, name: Option<&str>) -> Result<usize, SpaceError> {
        if self.count >= MAX_SPACES {
            return Err(SpaceError::CapacityFull);
        }
        let id = self.next_id;
        let (name_buf, name_len) = match name {
            Some(s) => encode_utf8_name(s)?,
            None => format_default_space_name(id),
        };
        self.next_id = self.next_id.saturating_add(1).max(1);
        let idx = self.count;
        self.spaces[idx] = SpaceSlot {
            id,
            name_buf,
            name_len,
            window_count: 0,
            urgent: false,
        };
        self.count += 1;
        Ok(idx)
    }

    /// Close an empty Space at `index`. Refuses if it still has active windows
    /// or if it is the last remaining Space. Returns the closed Space's `id`.
    pub fn close_empty(&mut self, index: usize) -> Result<u16, SpaceError> {
        if index >= self.count {
            return Err(SpaceError::InvalidIndex);
        }
        if self.count <= 1 {
            return Err(SpaceError::CannotCloseLastSpace);
        }
        if self.spaces[index].window_count > 0 {
            return Err(SpaceError::SpaceNotEmpty);
        }
        let closed_id = self.spaces[index].id;
        for i in index..self.count - 1 {
            self.spaces[i] = self.spaces[i + 1];
        }
        self.count -= 1;
        self.spaces[self.count] = SpaceSlot::empty();

        if self.active > index {
            self.active -= 1;
        } else if self.active >= self.count {
            self.active = self.count - 1;
        }
        Ok(closed_id)
    }

    /// Swap two Spaces at indices `a` and `b`, preserving the active Space identity.
    pub fn swap(&mut self, a: usize, b: usize) -> Result<(), SpaceError> {
        if a >= self.count || b >= self.count {
            return Err(SpaceError::InvalidIndex);
        }
        if a == b {
            return Ok(());
        }
        self.spaces.swap(a, b);
        if self.active == a {
            self.active = b;
        } else if self.active == b {
            self.active = a;
        }
        Ok(())
    }

    /// Move a Space from index `from` to index `to`, shifting intermediate Spaces
    /// and preserving the active Space identity.
    pub fn move_space(&mut self, from: usize, to: usize) -> Result<(), SpaceError> {
        if from >= self.count || to >= self.count {
            return Err(SpaceError::InvalidIndex);
        }
        if from == to {
            return Ok(());
        }
        let moved = self.spaces[from];
        if from < to {
            for i in from..to {
                self.spaces[i] = self.spaces[i + 1];
            }
            if self.active == from {
                self.active = to;
            } else if self.active > from && self.active <= to {
                self.active -= 1;
            }
        } else {
            for i in (to + 1..=from).rev() {
                self.spaces[i] = self.spaces[i - 1];
            }
            if self.active == from {
                self.active = to;
            } else if self.active >= to && self.active < from {
                self.active += 1;
            }
        }
        self.spaces[to] = moved;
        Ok(())
    }

    /// Set the active-window count for Space `index`.
    pub fn set_window_count(&mut self, index: usize, count: u16) -> Result<(), SpaceError> {
        if index >= self.count {
            return Err(SpaceError::InvalidIndex);
        }
        self.spaces[index].window_count = count;
        Ok(())
    }

    /// Increment the active-window count for Space `index`.
    pub fn inc_window_count(&mut self, index: usize) -> Result<u16, SpaceError> {
        if index >= self.count {
            return Err(SpaceError::InvalidIndex);
        }
        self.spaces[index].window_count = self.spaces[index].window_count.saturating_add(1);
        Ok(self.spaces[index].window_count)
    }

    /// Decrement the active-window count for Space `index`.
    pub fn dec_window_count(&mut self, index: usize) -> Result<u16, SpaceError> {
        if index >= self.count {
            return Err(SpaceError::InvalidIndex);
        }
        self.spaces[index].window_count = self.spaces[index].window_count.saturating_sub(1);
        Ok(self.spaces[index].window_count)
    }

    #[inline]
    pub fn window_count(&self, index: usize) -> Option<u16> {
        self.get(index).map(|s| s.window_count)
    }

    /// Sum of active windows across all Spaces.
    pub fn total_windows(&self) -> u32 {
        let mut sum = 0u32;
        for i in 0..self.count {
            sum += self.spaces[i].window_count as u32;
        }
        sum
    }

    /// Mark or clear the urgent indicator on Space `index`.
    pub fn set_urgent(&mut self, index: usize, urgent: bool) -> Result<(), SpaceError> {
        if index >= self.count {
            return Err(SpaceError::InvalidIndex);
        }
        self.spaces[index].urgent = urgent;
        Ok(())
    }

    /// Populate `out` with `SpacePill` descriptors for SilkBar's pill strip.
    /// Returns the number of pills written.
    pub fn pill_strip(&self, out: &mut [SpacePill]) -> usize {
        let n = self.count.min(out.len());
        for i in 0..n {
            let s = &self.spaces[i];
            out[i] = SpacePill {
                index: i as u8,
                id: s.id,
                active: i == self.active,
                window_count: s.window_count,
                urgent: s.urgent,
                name_buf: s.name_buf,
                name_len: s.name_len,
            };
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_rename() {
        let mut mgr = SpacesManager::new();
        assert_eq!(mgr.len(), 4);
        assert_eq!(mgr.active_index(), 0);
        assert_eq!(mgr.get(0).unwrap().name(), "Main");
        assert_eq!(mgr.get(1).unwrap().name(), "Code");
        assert_eq!(mgr.get(2).unwrap().name(), "Web");
        assert_eq!(mgr.get(3).unwrap().name(), "Media");

        assert_eq!(mgr.rename(1, "  Quil Dev  "), Ok(()));
        assert_eq!(mgr.get(1).unwrap().name(), "Quil Dev");
        assert_eq!(mgr.rename(1, "   "), Err(SpaceError::InvalidName));
        assert_eq!(mgr.rename(9, "Nope"), Err(SpaceError::InvalidIndex));
    }

    #[test]
    fn dynamic_create_up_to_16_and_close_empty() {
        let mut mgr = SpacesManager::new();
        // Create 12 more spaces to reach MAX_SPACES = 16.
        for i in 0..12 {
            let idx = mgr.create(if i == 0 { Some("Spindle") } else { None }).unwrap();
            assert_eq!(idx, 4 + i);
        }
        assert_eq!(mgr.len(), MAX_SPACES);
        assert_eq!(mgr.get(4).unwrap().name(), "Spindle");
        assert_eq!(mgr.get(5).unwrap().name(), "Space 6");
        assert_eq!(mgr.create(Some("Overflow")), Err(SpaceError::CapacityFull));

        // Put a window on Space 4 -> cannot close.
        assert_eq!(mgr.inc_window_count(4), Ok(1));
        assert_eq!(mgr.close_empty(4), Err(SpaceError::SpaceNotEmpty));

        // Remove window -> close succeeds.
        assert_eq!(mgr.dec_window_count(4), Ok(0));
        mgr.switch_to(5).unwrap();
        let active_id_before = mgr.active_space().id;
        assert!(mgr.close_empty(4).is_ok());
        assert_eq!(mgr.len(), 15);
        // Active index shifted left from 5 to 4, keeping the same Space active.
        assert_eq!(mgr.active_index(), 4);
        assert_eq!(mgr.active_space().id, active_id_before);

        // Close down to 1 space, then refuse closing the last one.
        while mgr.len() > 1 {
            assert!(mgr.close_empty(mgr.len() - 1).is_ok());
        }
        assert_eq!(mgr.close_empty(0), Err(SpaceError::CannotCloseLastSpace));
    }

    #[test]
    fn reorder_swap_and_move_preserve_active_space() {
        let mut mgr = SpacesManager::new();
        mgr.switch_to(1).unwrap(); // Active = "Code" (id=2)
        assert_eq!(mgr.active_space().name(), "Code");

        // Swap index 1 ("Code") with index 3 ("Media").
        assert_eq!(mgr.swap(1, 3), Ok(()));
        assert_eq!(mgr.active_index(), 3);
        assert_eq!(mgr.active_space().name(), "Code");
        assert_eq!(mgr.get(1).unwrap().name(), "Media");

        // Move index 3 ("Code") to index 0 -> order becomes [Code, Main, Media, Web].
        assert_eq!(mgr.move_space(3, 0), Ok(()));
        assert_eq!(mgr.active_index(), 0);
        assert_eq!(mgr.active_space().name(), "Code");
        assert_eq!(mgr.get(1).unwrap().name(), "Main");
        assert_eq!(mgr.get(2).unwrap().name(), "Media");
        assert_eq!(mgr.get(3).unwrap().name(), "Web");
    }

    #[test]
    fn window_counts_and_silkbar_pill_strip() {
        let mut mgr = SpacesManager::new();
        assert_eq!(mgr.set_window_count(0, 2), Ok(()));
        assert_eq!(mgr.inc_window_count(1), Ok(1));
        assert_eq!(mgr.set_urgent(2, true), Ok(()));
        assert_eq!(mgr.total_windows(), 3);

        let mut pills = [SpacePill::empty(); MAX_SPACES];
        let n = mgr.pill_strip(&mut pills);
        assert_eq!(n, 4);
        assert_eq!(pills[0].name(), "Main");
        assert!(pills[0].active);
        assert_eq!(pills[0].window_count, 2);

        assert_eq!(pills[1].name(), "Code");
        assert!(!pills[1].active);
        assert_eq!(pills[1].window_count, 1);

        assert_eq!(pills[2].name(), "Web");
        assert!(pills[2].urgent);

        // Switching to Space 2 clears its urgent flag.
        mgr.switch_to(2).unwrap();
        mgr.pill_strip(&mut pills);
        assert!(pills[2].active);
        assert!(!pills[2].urgent);
    }
}
