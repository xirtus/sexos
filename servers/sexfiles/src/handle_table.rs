// SPDX-License-Identifier: GPL-3.0-only
//! One client's open handles (`sex_pdx::fs::OPEN`): numbers Files gave out, and what
//! each names. Nothing here knows a filesystem: host tests build it alone
//! (`crates/sexfs/tests/handle_table.rs`).
use alloc::vec::Vec;

/// A handle is a slot (1-based, low `INDEX_BITS`) and the slot's generation, which
/// changes every time the slot is given out: a number from an earlier open, or from
/// before Files restarted, names nothing.
const INDEX_BITS: u32 = 10;
const GEN_MASK: u32 = (1 << (24 - INDEX_BITS)) - 1;
pub const MAX: usize = (1 << INDEX_BITS) - 1;

struct Slot<N> { gen: u32, node: Option<N> }
pub struct Table<N> { slots: Vec<Slot<N>>, open: usize, seed: u32 }

impl<N> Table<N> {
    /// `seed` starts the generations somewhere a table before this one likely was not.
    pub const fn new(seed: u32) -> Self { Table { slots: Vec::new(), open: 0, seed } }
    pub fn open(&self) -> usize { self.open }
    /// The handle for `node`; None when the client holds `MAX` already.
    pub fn insert(&mut self, node: N) -> Option<u32> {
        let index = match self.slots.iter().position(|s| s.node.is_none()) {
            Some(i) => i,
            None if self.slots.len() < MAX => { self.slots.push(Slot { gen: self.seed & GEN_MASK, node: None }); self.slots.len() - 1 }
            None => return None,
        };
        let slot = &mut self.slots[index];
        slot.gen = (slot.gen + 1) & GEN_MASK;
        slot.node = Some(node);
        self.open += 1;
        Some(slot.gen << INDEX_BITS | (index as u32 + 1))
    }
    fn index(&self, handle: u32) -> Option<usize> {
        let index = (handle & MAX as u32).checked_sub(1)? as usize;
        if handle >> 24 != 0 { return None; }
        self.slots.get(index).filter(|s| s.gen == handle >> INDEX_BITS && s.node.is_some()).map(|_| index)
    }
    pub fn get(&self, handle: u32) -> Option<&N> { self.slots[self.index(handle)?].node.as_ref() }
    pub fn remove(&mut self, handle: u32) -> Option<N> {
        let index = self.index(handle)?;
        let node = self.slots[index].node.take();
        self.open -= 1;
        node
    }
    /// Closes every handle `gone` says so of; how many.
    pub fn revoke(&mut self, mut gone: impl FnMut(&N) -> bool) -> usize {
        let mut n = 0;
        for s in self.slots.iter_mut() {
            if s.node.as_ref().is_some_and(&mut gone) { s.node = None; n += 1; }
        }
        self.open -= n;
        n
    }
    /// Closes them all (the run ended). Generations go on, so its numbers stay dead.
    pub fn clear(&mut self) -> usize { self.revoke(|_| true) }
}
