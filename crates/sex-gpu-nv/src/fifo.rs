// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Read-only R535 FIFO inventory, as advertised by the firmware.

use crate::{rd32, Error};

pub const DEVICE_TABLE_ENTRIES: u32 = 32;
pub const DEVICE_TABLE_LIMIT: u32 = 256;
const HEADER: usize = 12;
const ENTRY: usize = 100;
pub(crate) const DEVICE_TABLE_BYTES: usize = HEADER + DEVICE_TABLE_ENTRIES as usize * ENTRY;

// R535 gpu_engine_type.h and g_kernel_fifo_nvoc.h.
const FIRST_COPY_ENGINE: u32 = 9;
const LAST_COPY_ENGINE: u32 = 18;
const ENGINE_DESCRIPTOR: usize = 0;
const RM_ENGINE_TYPE: usize = 2;
const RUNLIST: usize = 3;
const RUNLIST_PRI_BASE: usize = 11;

#[derive(Debug, PartialEq, Eq)]
pub struct CopyRoute {
    pub index: u32,
    pub descriptor: u32,
    pub runlist: u32,
    pub runlist_base: u32,
}

pub struct DevicePage<'a> {
    base: u32,
    entries: &'a [u8],
    more: bool,
}

impl<'a> DevicePage<'a> {
    pub(crate) fn parse(bytes: &'a [u8], base: u32) -> Result<Self, Error> {
        let count = rd32(bytes, 4).filter(|&n| n <= DEVICE_TABLE_ENTRIES)
            .ok_or(Error::Gsp("invalid FIFO entry count"))?;
        let more = match bytes.get(8) {
            Some(0) => false,
            Some(1) if base + DEVICE_TABLE_ENTRIES < DEVICE_TABLE_LIMIT => true,
            _ => return Err(Error::Gsp("invalid FIFO continuation")),
        };
        if rd32(bytes, 0) != Some(base) || bytes.len() != DEVICE_TABLE_BYTES {
            return Err(Error::Gsp("invalid FIFO table page"));
        }
        Ok(Self { base, entries: &bytes[HEADER..HEADER + count as usize * ENTRY], more })
    }

    pub fn next_base(&self) -> Option<u32> {
        self.more.then_some(self.base + DEVICE_TABLE_ENTRIES)
    }

    pub fn copy_routes(&self) -> impl Iterator<Item = CopyRoute> + '_ {
        self.entries.chunks_exact(ENTRY).filter_map(|entry| {
            let field = |index| rd32(entry, index * 4).unwrap();
            let engine = field(RM_ENGINE_TYPE);
            (FIRST_COPY_ENGINE..=LAST_COPY_ENGINE).contains(&engine).then(|| CopyRoute {
                index: engine - FIRST_COPY_ENGINE,
                descriptor: field(ENGINE_DESCRIPTOR),
                runlist: field(RUNLIST),
                runlist_base: field(RUNLIST_PRI_BASE),
            })
        })
    }
}
