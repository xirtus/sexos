// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Single-page GPFIFO variant of Nouveau v6.13 r535_chan_ramfc_write.
//! Offsets are from NVIDIA 535.113.01 alloc/alloc_channel.h.

use crate::{wr32, wr64, Error};
use core::ops::Range;

pub const CLASS: u32 = 0xc56f;
pub const PARAM_BYTES: usize = 360;

/// Values furnished by the live FIFO discovery and backing owners. All ranges
/// are half-open. The ring is GPU VA, instance and USERD are local VRAM,
/// and the method buffer is a coherent device DMA address. The smoke profile
/// uses a single 512-entry ring below 1 TiB. This cap is a placement policy.
pub struct CopyChannel {
    pub va_space: u32,
    pub channel_id: u16,
    pub runqueue: u8,
    pub copy_engine_type: u32,
    pub ring_va: Range<u64>,
    pub instance_vram: Range<u64>,
    pub userd_vram_page: Range<u64>,
    pub method_dma: Range<u64>,
    pub reported_method_bytes: u32,
}

impl CopyChannel {
    pub fn handle(&self) -> u32 {
        0xf1f00000 | u32::from(self.channel_id)
    }

    pub fn encode(&self) -> Result<[u8; PARAM_BYTES], Error> {
        let page = |r: &Range<u64>, bits| {
            r.start % 4096 == 0
                && r.end.checked_sub(r.start) == Some(4096)
                && r.end <= (1u64 << bits)
        };
        let id = u32::from(self.channel_id);
        let slot = id % 8;
        // Nouveau's r535_chan_id_get_locked rejects offset + size >= 4096.
        if id >= 4096
            || slot == 7
            || self.runqueue > 1
            || !(9..=18).contains(&self.copy_engine_type)
            || [
                0,
                crate::rm::CLIENT,
                crate::rm::DEVICE,
                crate::rm::SUBDEVICE,
                self.handle(),
            ]
            .contains(&self.va_space)
            || !page(&self.ring_va, 40u32)
            || self.ring_va.start == 0
            || !page(&self.instance_vram, 37u32)
            || !page(&self.userd_vram_page, 37u32)
            || self.instance_vram.start == self.userd_vram_page.start
            || self.method_dma.start == 0
            || self.method_dma.start % 4096 != 0
            || self.reported_method_bytes == 0
            || self.method_dma.end > 1u64 << 47
            || self.method_dma.end.checked_sub(self.method_dma.start)
                != Some(self.reported_method_bytes.into())
        {
            return Err(Error::Gsp("invalid copy channel placement or backing"));
        }
        let mut out = [0; PARAM_BYTES];
        wr64(&mut out, 8, self.ring_va.start);
        wr32(&mut out, 16, 512);
        let flags = (1 << 21) | ((id / 8) << 12) | (slot << 8) | (u32::from(self.runqueue) << 4);
        wr32(&mut out, 20, flags);
        wr32(&mut out, 28, self.va_space);
        wr32(&mut out, 128, self.copy_engine_type);
        let mut descriptor = |offset, base, bytes, space, cache| {
            wr64(&mut out, offset, base);
            wr64(&mut out, offset + 8, bytes);
            wr32(&mut out, offset + 16, space);
            wr32(&mut out, offset + 20, cache);
        };
        descriptor(144, self.instance_vram.start, 4096, 2, 1);
        descriptor(
            168,
            self.userd_vram_page.start + u64::from(slot) * 512,
            512,
            2,
            1,
        );
        descriptor(192, self.instance_vram.start, 512, 2, 1);
        descriptor(
            216,
            self.method_dma.start,
            self.reported_method_bytes.into(),
            1,
            0,
        );
        wr32(&mut out, 244, (1 << 2) | (1 << 4)); // USER, both notifier types NONE
        Ok(out)
    }
}
