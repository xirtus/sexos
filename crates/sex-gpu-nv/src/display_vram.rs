// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Private display and copy allocations in one GPU ownership epoch. The service
//! must retain one owner until confirmed hardware teardown/reset, and serialize
//! other VRAM allocations with it. This module performs no device I/O.
use crate::layout::Range;
use crate::rm::StaticInfo;
use crate::Error;

pub const INSTANCE_SIZE: u64 = 65536;
pub const COPY_BATCH_BYTES: u64 = 8 * 4096;

#[derive(Debug)]
pub struct DisplayInstance {
    address: u64,
    pub(crate) channels_reserved: bool,
    pub(crate) registration: crate::display::CommonStage,
}

impl DisplayInstance {
    pub fn address(&self) -> u64 { self.address }

    /// The extent that other service-owned allocations must exclude.
    pub fn extent(&self) -> Range { Range { addr: self.address, size: INSTANCE_SIZE } }
}

/// Service-owned slot. A successful reservation stays occupied when callers
/// drop their borrow or a subsequent registration RPC fails.
#[derive(Debug, Default)]
pub struct DisplayVram {
    instance: Option<DisplayInstance>,
    copy_batch: Option<Range>,
}

impl DisplayVram {
    pub fn instance(&self) -> Option<&DisplayInstance> { self.instance.as_ref() }

    pub(crate) fn instance_mut(&mut self) -> Option<&mut DisplayInstance> { self.instance.as_mut() }

    /// `firmware_start` is Report.layout.non_wpr_heap.addr, the exclusive upper
    /// bound. Supply all live scanout and other allocations as GPU-local ranges.
    /// None indicates missing ownership evidence. Some(&[]) asserts a verified
    /// empty inventory. A successful call is one-shot for this owner.
    pub fn reserve_instance(
        &mut self, info: &StaticInfo, firmware_start: u64, live: Option<&[Range]>,
    ) -> Result<&DisplayInstance, Error> {
        if self.instance.is_some() { return Err(Error::Gsp("display instance already reserved")); }
        let extent = find_extent(info, firmware_start, live, self.copy_batch, INSTANCE_SIZE, INSTANCE_SIZE)?;
        Ok(self.instance.insert(DisplayInstance { address: extent.addr, channels_reserved: false, registration: crate::display::CommonStage::Reserved }))
    }

    /// Reserve eight contiguous 4 KiB pages in the same host heap as display.
    /// The owner keeps the complete batch occupied through any later failure.
    /// Supply the first firmware-owned byte and complete GPU-local inventory
    /// under the same serialized device owner as reserve_instance().
    pub fn reserve_copy_batch(
        &mut self, info: &StaticInfo, firmware_start: u64, live: Option<&[Range]>,
    ) -> Result<Range, Error> {
        if self.copy_batch.is_some() { return Err(Error::Gsp("copy batch already reserved")); }
        let limit = firmware_start.min(info.fb_length).min(1 << 37);
        let extent = find_extent(info, limit, live, self.instance().map(DisplayInstance::extent),
                                 COPY_BATCH_BYTES, 4096)?;
        self.copy_batch = Some(extent);
        Ok(extent)
    }
}

fn find_extent(info: &StaticInfo, limit: u64, live: Option<&[Range]>, sibling: Option<Range>,
               bytes: u64, alignment: u64) -> Result<Range, Error> {
    let live = live.ok_or(Error::Gsp("unknown live VRAM allocations"))?;
    for range in live {
        if range.size == 0 || range.addr.checked_add(range.size).is_none() {
            return Err(Error::Gsp("invalid live VRAM allocation"));
        }
    }

    for region in info.regions().iter().filter(|r| r.display_heap_eligible()) {
        let mut start = region.base;
        while let Some(addr) = start.checked_next_multiple_of(alignment) {
            let Some(end) = addr.checked_add(bytes) else { break };
            if end > limit || end - 1 > region.limit { break; }
            // Advance past every intersecting exclusion, regardless of input order.
            let blocked_until = live.iter().chain(sibling.iter())
                .filter(|r| r.addr < end && addr < r.end())
                .map(Range::end).max();
            match blocked_until {
                Some(next) => start = next,
                None => return Ok(Range { addr, size: bytes }),
            }
        }
    }
    Err(Error::Gsp("no eligible VRAM extent"))
}
