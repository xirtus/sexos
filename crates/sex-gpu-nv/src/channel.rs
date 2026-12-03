// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Single-page GPFIFO variant of Nouveau v6.13 r535_chan_ramfc_write.
//! Offsets are from NVIDIA 535.113.01 alloc/alloc_channel.h.

use crate::{chip::Chip, fifo::{CopyRoute, GrRoute}, pte::Aperture, wr32, wr64, Error, Mmio};
use core::ops::Range;

pub const CLASS: u32 = 0xc56f;
pub const PARAM_BYTES: usize = 360;
const CHANNELS_PER_USERD: u16 = 8;
const USERD_PAGE_KEYS: usize = 1 << 9; // R535 fixed page field is bits 20:12.
const MAX_FIXED_CHANNELS: u16 = USERD_PAGE_KEYS as u16 * CHANNELS_PER_USERD;

/// Host-side reservations for one exclusive GPU epoch. A key remains reserved
/// after its token is dropped. R535 independently accepts or rejects the fixed
/// allocation, including collisions with objects outside this host allocator.
/// Nouveau v6.13 r535_chan_id_get_locked shares its reserved USERD page keys
/// across the GPU; NVIDIA R535 kfifoChidMgrAllocChid determines availability
/// when allocating the fixed page/index against its own FIFO heap.
pub struct HostCopyChannels {
    reserved_pages: [u64; USERD_PAGE_KEYS / 64],
}

/// A host-reserved USERD page key and one channel slot on an observed FIFO route.
/// This becomes an allocated RM channel only when RM accepts the fixed request.
#[derive(Debug)]
pub struct HostChannelReservation {
    pub(crate) id: u16,
    pub(crate) engine: u32,
    pub(crate) gr_route: Option<GrRoute>,
}

impl HostCopyChannels {
    /// # Safety
    /// Create one allocator for the entire exclusive GA104 R535 host-driver
    /// epoch, before issuing any host channel allocations. Serialize every
    /// host use of this USERD-key namespace through it. Dropping or recreating
    /// the allocator must not make keys reusable before verified teardown.
    pub unsafe fn new() -> Self {
        Self { reserved_pages: [0; USERD_PAGE_KEYS / 64] }
    }

    /// Reserve the whole USERD page key for one private smoke channel. A
    /// runlist capacity check bounds the request without treating CHRAM as a
    /// free-ID list. The firmware still arbitrates its own fixed-ID heap.
    pub fn reserve(
        &mut self,
        mmio: &mut impl Mmio,
        chip: Chip,
        route: &CopyRoute,
        id: u16,
    ) -> Result<HostChannelReservation, Error> {
        let geometry = route.ga104_geometry(mmio, chip)?;
        if route.index > 9 { return Err(Error::Gsp("invalid GA104 copy engine route")); }
        self.reserve_for_engine(geometry.channels, id, 9 + route.index)
    }

    /// GR and CE reserve from the same epoch-wide USERD page namespace.
    pub fn reserve_gr(
        &mut self, mmio: &mut impl Mmio, chip: Chip,
        route: &GrRoute, id: u16,
    ) -> Result<HostChannelReservation, Error> {
        let geometry = route.ga104_geometry(mmio, chip)?;
        if route.index > 7 { return Err(Error::Gsp("invalid GA104 GR engine route")); }
        let mut reservation = self.reserve_for_engine(geometry.channels, id, 1 + route.index)?;
        reservation.gr_route = Some(*route);
        Ok(reservation)
    }

    fn reserve_for_engine(
        &mut self, channels: u32, id: u16, engine: u32,
    ) -> Result<HostChannelReservation, Error> {
        let key = usize::from(id / CHANNELS_PER_USERD);
        let slot = id % CHANNELS_PER_USERD;
        if id >= MAX_FIXED_CHANNELS || slot == CHANNELS_PER_USERD - 1
            || ((key + 1) * usize::from(CHANNELS_PER_USERD)) as u32 > channels
        {
            return Err(Error::Gsp("invalid GA104 host channel reservation"));
        }
        let word = &mut self.reserved_pages[key / 64];
        let bit = 1 << (key % 64);
        if *word & bit != 0 {
            return Err(Error::Gsp("GA104 host USERD page key already reserved"));
        }
        *word |= bit;
        Ok(HostChannelReservation { id, engine, gr_route: None })
    }
}


/// Values furnished by the live FIFO discovery and backing owners. All ranges
/// are half-open. The ring is GPU VA, instance and USERD use the selected
/// aperture, and the method buffer is a coherent device DMA address. The smoke profile
/// uses a single 512-entry ring below 1 TiB. This cap is a placement policy.
pub struct CopyChannel {
    pub va_space: u32,
    pub channel_id: u16,
    pub runqueue: u8,
    pub copy_engine_type: u32,
    pub ring_va: Range<u64>,
    pub aperture: Aperture,
    pub instance: Range<u64>,
    pub userd_page: Range<u64>,
    pub method_dma: Range<u64>,
    pub reported_method_bytes: u32,
}

impl CopyChannel {
    pub fn handle(&self) -> u32 {
        0xf1f00000 | u32::from(self.channel_id)
    }

    pub fn encode(&self) -> Result<[u8; PARAM_BYTES], Error> {
        self.encode_for_engine(9..=18)
    }

    pub(crate) fn encode_for_engine(&self, engines: core::ops::RangeInclusive<u32>) -> Result<[u8; PARAM_BYTES], Error> {
        let page = |r: &Range<u64>, bits| {
            r.start % 4096 == 0
                && r.end.checked_sub(r.start) == Some(4096)
                && r.end <= (1u64 << bits)
        };
        // R535 g_mem_desc_nvoc.h and nv_memory_type.h. kernel_channel.c
        // passes these descriptor fields through memdescCreate/Describe.
        let (bits, space, cache) = match self.aperture {
            Aperture::LocalVideo => (37, 2, 1),
            Aperture::CoherentSystem => (47, 1, 0),
        };
        let id = u32::from(self.channel_id);
        let slot = id % u32::from(CHANNELS_PER_USERD);
        // Nouveau's r535_chan_id_get_locked rejects offset + size >= 4096.
        if id >= u32::from(MAX_FIXED_CHANNELS)
            || slot == u32::from(CHANNELS_PER_USERD - 1)
            || self.runqueue > 1
            || !engines.contains(&self.copy_engine_type)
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
            || !page(&self.instance, bits)
            || !page(&self.userd_page, bits)
            || self.instance.start == self.userd_page.start
            || self.aperture == Aperture::CoherentSystem
                && [&self.instance, &self.userd_page].into_iter().any(|range| {
                    range.start == 0
                        || range.start < self.method_dma.end && self.method_dma.start < range.end
                })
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
        let flags = (1 << 21) | ((id / u32::from(CHANNELS_PER_USERD)) << 12) | (slot << 8) | (u32::from(self.runqueue) << 4);
        wr32(&mut out, 20, flags);
        wr32(&mut out, 28, self.va_space);
        wr32(&mut out, 128, self.copy_engine_type);
        let mut descriptor = |offset, base, bytes, space, cache| {
            wr64(&mut out, offset, base);
            wr64(&mut out, offset + 8, bytes);
            wr32(&mut out, offset + 16, space);
            wr32(&mut out, offset + 20, cache);
        };
        descriptor(144, self.instance.start, 4096, space, cache);
        descriptor(
            168,
            self.userd_page.start + u64::from(slot) * 512,
            512,
            space,
            cache,
        );
        descriptor(192, self.instance.start, 512, space, cache);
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

#[cfg(test)]
mod tests {
    use super::*;

    struct Registers;
    impl Mmio for Registers {
        fn read(&mut self, offset: u32) -> u32 {
            match offset {
                0x904004 => 0x91400b, // 2048 channels, CHRAM at 0x914000
                0x904010 => 0x80041000,
                0x904014 => 0,
                _ => u32::MAX,
            }
        }
        fn write(&mut self, _: u32, _: u32) { panic!("read-only geometry"); }
    }

    #[test]
    fn gr_and_copy_cannot_reuse_one_userd_page_in_gpu_epoch() {
        let chip = Chip::decode(0xb74000a1).unwrap();
        let mut mmio = Registers;
        let mut host = unsafe { HostCopyChannels::new() };
        let gr = GrRoute { index: 0, descriptor: 0x70, runlist: 0, runlist_base: 0x904000 };
        let ce = CopyRoute { index: 2, descriptor: 0x72, runlist: 0, runlist_base: 0x904000 };
        let golden = host.reserve_gr(&mut mmio, chip, &gr, 0).unwrap();
        let child = host.reserve_gr(&mut mmio, chip, &gr, 32).unwrap();
        assert_eq!((golden.id, child.id), (0, 32));
        assert!(host.reserve(&mut mmio, chip, &ce, 1).is_err());
        assert!(host.reserve(&mut mmio, chip, &ce, 33).is_err());
        let reserved = host.reserve_gr(&mut mmio, chip, &gr, 16).unwrap();
        assert_eq!(reserved.engine, 1);
        drop(reserved);
        assert!(host.reserve(&mut mmio, chip, &ce, 17).is_err());
        assert_eq!(host.reserve(&mut mmio, chip, &ce, 24).unwrap().engine, 11);
    }
}
