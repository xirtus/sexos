// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Planning for a single display instance in one GPU ownership epoch. The service
//! must retain one owner until confirmed hardware teardown/reset, and serialize
//! other VRAM allocations with it. This module performs no device I/O.
use crate::layout::Range;
use crate::rm::StaticInfo;
use crate::Error;

pub const INSTANCE_SIZE: u64 = 65536;

#[derive(Debug)]
pub struct DisplayInstance {
    address: u64,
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
}

impl DisplayVram {
    pub fn instance(&self) -> Option<&DisplayInstance> { self.instance.as_ref() }

    /// `firmware_start` is Report.layout.non_wpr_heap.addr, the exclusive upper
    /// bound. Supply all live scanout and other allocations as GPU-local ranges.
    /// None indicates missing ownership evidence. Some(&[]) asserts a verified
    /// empty inventory. A successful call is one-shot for this owner.
    pub fn reserve_instance(
        &mut self, info: &StaticInfo, firmware_start: u64, live: Option<&[Range]>,
    ) -> Result<&DisplayInstance, Error> {
        if self.instance.is_some() { return Err(Error::Gsp("display instance already reserved")); }
        let live = live.ok_or(Error::Gsp("unknown live VRAM allocations"))?;
        for range in live {
            if range.size == 0 || range.addr.checked_add(range.size).is_none() {
                return Err(Error::Gsp("invalid live VRAM allocation"));
            }
        }

        for region in info.regions().iter().filter(|r| r.display_heap_eligible()) {
            let mut start = region.base;
            while let Some(addr) = start.checked_next_multiple_of(INSTANCE_SIZE) {
                let Some(end) = addr.checked_add(INSTANCE_SIZE) else { break };
                if end > firmware_start || end - 1 > region.limit { break; }
                // Advance past every intersecting exclusion, regardless of input order.
                let blocked_until = live.iter()
                    .filter(|r| r.addr < end && addr < r.end())
                    .map(Range::end).max();
                match blocked_until {
                    Some(next) => start = next,
                    None => return Ok(self.instance.insert(DisplayInstance { address: addr })),
                }
            }
        }
        Err(Error::Gsp("no eligible display instance extent"))
    }
}
