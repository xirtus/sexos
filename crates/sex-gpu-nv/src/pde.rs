// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! R535 reserved-PDE backing requirements for the GA104 channel VA space.
//! These offsets describe slots in one dedicated, page-aligned backing allocation.
//! They are not GPU physical addresses. The caller must own pinned GPU-local backing
//! and the live page-table hierarchy before constructing COPY_SERVER_RESERVED_PDES.

use core::ops::Range;

pub const WINDOW_BYTES: u64 = 0x2000_0000;
const PAGE: u64 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    pub backing_offset: u64,
    pub descriptor_bytes: u64,
    pub page_shift: u8,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub va_first: u64,
    pub va_last: u64,
    levels: [Level; 3],
    count: usize,
}

impl Plan {
    pub fn levels(&self) -> &[Level] { &self.levels[..self.count] }
}

/// Check the reserved virtual window and distinct backing slots for the actual
/// two- or three-level hierarchy. R535 requests a 512 MiB window with 4 GiB
/// alignment; the RM descriptor uses an inclusive upper bound. Reserve a whole
/// backing page per level even though only 32 bytes describe the root directory.
pub fn plan(vm: Range<u64>, reserved_va: Range<u64>, backing_bytes: u64, root: u64, second: u64,
            third: Option<u64>) -> Option<Plan> {
    if reserved_va.start < vm.start || reserved_va.end > vm.end
        || reserved_va.start % (1u64 << 32) != 0
        || reserved_va.end.checked_sub(reserved_va.start)? != WINDOW_BYTES {
        return None;
    }
    let levels = [
        Level { backing_offset: root, descriptor_bytes: 32, page_shift: 47 },
        Level { backing_offset: second, descriptor_bytes: PAGE, page_shift: 38 },
        Level { backing_offset: third.unwrap_or_default(), descriptor_bytes: PAGE, page_shift: 29 },
    ];
    let count = if third.is_some() { 3 } else { 2 };
    for (i, level) in levels[..count].iter().enumerate() {
        let offset = level.backing_offset;
        if offset % PAGE != 0 || offset.checked_add(PAGE)? > backing_bytes
            || levels[..i].iter().any(|other| other.backing_offset == offset) {
            return None;
        }
    }
    Some(Plan { va_first: reserved_va.start, va_last: reserved_va.end - 1, levels, count })
}
