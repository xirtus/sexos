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

#[derive(Debug)]
pub struct LinearScanout {
    extent: Range,
    pitch_bytes: u32,
}

impl LinearScanout {
    pub fn extent(&self) -> Range { self.extent }
    pub fn pitch_bytes(&self) -> u32 { self.pitch_bytes }

    /// The DMA context for this particular extent starts at the first pixel.
    pub fn image(&self, context: u32) -> crate::scanout::LinearImage {
        crate::scanout::LinearImage {
            context,
            offset: 0,
            allocation_bytes: self.extent.size,
            pitch_bytes: self.pitch_bytes,
        }
    }
}

/// Service-owned slot. A successful reservation stays occupied when callers
/// drop their borrow or a subsequent registration RPC fails.
#[derive(Debug, Default)]
pub struct DisplayVram {
    instance: Option<DisplayInstance>,
    copy_batch: Option<Range>,
    scanout: Option<LinearScanout>,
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
        let siblings = [self.copy_batch, self.scanout.as_ref().map(LinearScanout::extent)];
        let extent = find_extent(info, firmware_start, live, &siblings, INSTANCE_SIZE, INSTANCE_SIZE)?;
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
        let siblings = [self.instance().map(DisplayInstance::extent), self.scanout.as_ref().map(LinearScanout::extent)];
        let extent = find_extent(info, limit, live, &siblings, COPY_BATCH_BYTES, 4096)?;
        self.copy_batch = Some(extent);
        Ok(extent)
    }

    /// Reserve one linear XRGB8888 surface in the same VRAM heap as the
    /// instance and copy pages. The reservation stays with the device owner.
    pub fn reserve_linear_scanout(
        &mut self, info: &StaticInfo, firmware_start: u64, live: Option<&[Range]>, width: u16, height: u16,
    ) -> Result<&LinearScanout, Error> {
        if self.scanout.is_some() { return Err(Error::Gsp("linear scanout already reserved")); }
        if width == 0 || height == 0 { return Err(Error::Gsp("empty scanout dimensions")); }
        let pitch_bytes = (u32::from(width) * 4).next_multiple_of(64);
        let bytes = (u64::from(pitch_bytes) * u64::from(height)).next_multiple_of(INSTANCE_SIZE);
        let limit = firmware_start.min(info.fb_length).min(1 << 37);
        let siblings = [self.instance().map(DisplayInstance::extent), self.copy_batch];
        let extent = find_extent(info, limit, live, &siblings, bytes, INSTANCE_SIZE)?;
        Ok(self.scanout.insert(LinearScanout { extent, pitch_bytes }))
    }
}

fn find_extent(info: &StaticInfo, limit: u64, live: Option<&[Range]>, siblings: &[Option<Range>],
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
            let blocked_until = live.iter().chain(siblings.iter().flatten())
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
