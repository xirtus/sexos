// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Read-only R535 FIFO inventory, as advertised by the firmware.

use crate::{chip::Chip, rd32, Error, Mmio};

pub const DEVICE_TABLE_ENTRIES: u32 = 32;
pub const DEVICE_TABLE_LIMIT: u32 = 256;
const HEADER: usize = 12;
const ENTRY: usize = 100;
pub(crate) const DEVICE_TABLE_BYTES: usize = HEADER + DEVICE_TABLE_ENTRIES as usize * ENTRY;

// R535 gpu_engine_type.h and g_kernel_fifo_nvoc.h.
const FIRST_COPY_ENGINE: u32 = 9;
const LAST_COPY_ENGINE: u32 = 18;
const FIRST_GR_ENGINE: u32 = 1;
const LAST_GR_ENGINE: u32 = 8;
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

/// An RM GR engine route advertised by this GPU's live FIFO device table.
/// The route index is relative to RM_ENGINE_TYPE_GR0, not a channel ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrRoute {
    pub index: u32,
    pub descriptor: u32,
    pub runlist: u32,
    pub runlist_base: u32,
}

const BAR0_END: u32 = 0x100_0000;
const MAX_CHANNELS: u32 = 4096;

#[derive(Debug, PartialEq, Eq)]
pub struct RunlistGeometry {
    pub channels: u32,
    pub channel_ram: u32,
    pub pbdma: [Option<u32>; 2],
}

impl RunlistGeometry {
    fn channel_state(&self, mmio: &mut impl Mmio, channel: u16) -> Result<u32, Error> {
        let channel = u32::from(channel);
        if channel >= self.channels {
            return Err(Error::Gsp("GA104 channel outside runlist"));
        }
        // R535 dev_runlist.h: NV_CHRAM_CHANNEL(i) is one word per channel.
        let state = mmio.read(self.channel_ram + channel * 4);
        if state == u32::MAX {
            return Err(Error::Gsp("unreadable GA104 channel state"));
        }
        Ok(state)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PbdmaReadback {
    pub base: u32,
    pub status: u32,
    pub sched: u32,
    pub intr0: u32,
    pub intr1: u32,
    pub gp_indices: Option<(u32, u32)>,
}

impl CopyRoute {
    /// Read the selected runlist's PBDMA slots. Hardware GP indices describe
    /// this channel only while CHRAM says it is resident on a PBDMA.
    pub fn ga104_pbdma_readbacks(&self, mmio: &mut impl Mmio, chip: Chip,
                                 channel: u16) -> Result<[Option<PbdmaReadback>; 2], Error> {
        let geometry = self.ga104_geometry(mmio, chip)?;
        let chram = self.ga104_channel_state(mmio, chip, channel)?;
        let mut result = [None; 2];
        for (slot, base) in result.iter_mut().zip(geometry.pbdma) {
            let Some(base) = base else { continue };
            // NVIDIA GA100 dev_pbdma.ref: offsets relative to the selected
            // 0x800-byte PBDMA register bank. These reads do not acknowledge IRQs.
            let status = mmio.read(base + 0x100);
            let sched = mmio.read(base + 0x15c);
            let intr0 = mmio.read(base + 0x108);
            let intr1 = mmio.read(base + 0x148);
            if [status, sched, intr0, intr1].contains(&u32::MAX) {
                return Err(Error::Gsp("unreadable GA104 PBDMA status"));
            }
            let gp_indices = if chram & (1 << 6) != 0 {
                Some((mmio.read(base + 0x14), mmio.read(base)))
            } else {
                None
            };
            *slot = Some(PbdmaReadback { base, status, sched, intr0, intr1, gp_indices });
        }
        Ok(result)
    }

    /// Sample a GA104 channel's CHRAM state without changing scheduling.
    /// A zero value means no state was observed. The RM allocator may still
    /// own the channel, so this sample cannot authorize using the ID.
    pub fn ga104_channel_state(&self, mmio: &mut impl Mmio, chip: Chip, channel: u16) -> Result<u32, Error> {
        let geometry = self.ga104_geometry(mmio, chip)?;
        geometry.channel_state(mmio, channel)
    }

    /// A local runlist observation. A clear result leaves PCIe DMA and
    /// any outstanding posted writes unproven.
    pub fn ga104_channel_idle(&self, mmio: &mut impl Mmio, chip: Chip, channel: u16) -> Result<bool, Error> {
        // R535 dev_runlist.h: CHRAM CHANNEL flags for pending work, engines,
        // PBDMA, faults and failed semaphore acquisition.
        const BUSY: u32 = (1 << 2) | (1 << 3) | (1 << 6) | (1 << 7) | (0xf << 8);
        const FAULT: u32 = (1 << 4) | (1 << 5) | (1 << 12);
        let state = self.ga104_channel_state(mmio, chip, channel)?;
        if state & FAULT != 0 {
            return Err(Error::Gsp("GA104 copy channel fault in CHRAM"));
        }
        Ok(state & BUSY == 0)
    }

    /// Read GA104's runlist channel geometry and the enabled PBDMA slots.
    /// These are register locations and capacity, not free channel IDs.
    pub fn ga104_geometry(&self, mmio: &mut impl Mmio, chip: Chip) -> Result<RunlistGeometry, Error> {
        ga104_geometry(self.runlist_base, mmio, chip)
    }
}

impl GrRoute {
    /// Read this GR route's CHRAM slot using the live runlist geometry.
    pub fn ga104_channel_state(&self, mmio: &mut impl Mmio, chip: Chip, channel: u16) -> Result<u32, Error> {
        self.ga104_geometry(mmio, chip)?.channel_state(mmio, channel)
    }

    /// Require this GR route's own slot to be enabled and fault-free.
    /// A false result means the enabled channel is still busy.
    pub fn ga104_channel_ready(&self, mmio: &mut impl Mmio, chip: Chip, channel: u16) -> Result<bool, Error> {
        gr_channel_ready(self.ga104_channel_state(mmio, chip, channel)?)
    }

    /// Read-only route geometry. This does not reserve or schedule a channel.
    pub fn ga104_geometry(&self, mmio: &mut impl Mmio, chip: Chip) -> Result<RunlistGeometry, Error> {
        ga104_geometry(self.runlist_base, mmio, chip)
    }
}

/// Interpret one raw GR CHRAM sample without reading or writing MMIO.
pub fn gr_channel_ready(state: u32) -> Result<bool, Error> {
    // NVIDIA 535.113.01 kernel-open/nvidia-uvm/hwref/ampere/ga100/dev_runlist.h:
    // ENABLE is bit 1. Bit 0 is the write-only WRITE_CONTROL field.
    const ENABLE: u32 = 1 << 1;
    const FAULT: u32 = (1 << 4) | (1 << 5) | (1 << 12);
    const BUSY: u32 = (1 << 2) | (1 << 3) | (1 << 6) | (1 << 7) | (0xf << 8);
    if state & FAULT != 0 {
        return Err(Error::Gsp("GR control channel fault in CHRAM"));
    }
    if state & ENABLE == 0 {
        return Err(Error::Gsp("GR control channel disabled in CHRAM"));
    }
    Ok(state & BUSY == 0)
}

/// After an exact fence write, require no active execution or fault bits.
/// NEXT and ON_PBDMA/ON_ENG only describe residency; they may remain set
/// after the packet completes. This is not a teardown or DMA-unmap proof.
pub fn gr_channel_fence_quiet(state: u32) -> Result<bool, Error> {
    // NVIDIA R535 GA100 dev_runlist.h: ENABLE=1, BUSY=3, FAULTED=4/5,
    // PENDING=8, CTX_RELOAD=9, PBDMA_BUSY=10, ENG_BUSY=11,
    // ACQUIRE_FAIL=12. NEXT=2 and ON_PBDMA/ON_ENG=6/7 are residency.
    const ENABLE: u32 = 1 << 1;
    const FAULT: u32 = (1 << 4) | (1 << 5) | (1 << 12);
    const ACTIVE: u32 = (1 << 3) | (0xf << 8);
    if state & FAULT != 0 {
        return Err(Error::Gsp("GR control channel fault in CHRAM"));
    }
    if state & ENABLE == 0 {
        return Err(Error::Gsp("GR control channel disabled in CHRAM"));
    }
    Ok(state & ACTIVE == 0)
}

fn ga104_geometry(base: u32, mmio: &mut impl Mmio, chip: Chip) -> Result<RunlistGeometry, Error> {
        if chip.chipset != 0x174 || base == 0 || base & 3 != 0 || base > BAR0_END - 0x18 {
            return Err(Error::Gsp("invalid GA104 runlist base"));
        }
        // Nouveau v6.13 ga100_runl_new: channel config at +0x004 and two
        // PBDMA config words at +0x010/+0x014.
        let config = mmio.read(base + 0x004);
        let channels = 1u32 << (config & 0xf);
        let channel_ram = config & !0xf;
        if config == u32::MAX || channels > MAX_CHANNELS || channel_ram == 0
            || channel_ram > BAR0_END - channels * 4 {
            return Err(Error::Gsp("invalid GA104 channel RAM geometry"));
        }
        let mut pbdma = [None; 2];
        for (index, addr) in pbdma.iter_mut().enumerate() {
            let value = mmio.read(base + 0x010 + index as u32 * 4);
            if value == u32::MAX { return Err(Error::Gsp("unreadable GA104 PBDMA config")); }
            if value & (1 << 31) != 0 {
                let register = value & 0x03ff_fc00;
                if !(0x04_0000..BAR0_END).contains(&register)
                    || (register - 0x04_0000) % 0x800 != 0 {
                    return Err(Error::Gsp("invalid GA104 PBDMA register"));
                }
                *addr = Some(register);
            }
        }
        if pbdma == [None, None] || pbdma[0].is_some() && pbdma[0] == pbdma[1] {
            return Err(Error::Gsp("invalid GA104 runlist PBDMA slots"));
        }
        Ok(RunlistGeometry { channels, channel_ram, pbdma })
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

    pub fn gr_routes(&self) -> impl Iterator<Item = GrRoute> + '_ {
        self.entries.chunks_exact(ENTRY).filter_map(|entry| {
            let field = |index| rd32(entry, index * 4).unwrap();
            let engine = field(RM_ENGINE_TYPE);
            (FIRST_GR_ENGINE..=LAST_GR_ENGINE).contains(&engine).then(|| GrRoute {
                index: engine - FIRST_GR_ENGINE,
                descriptor: field(ENGINE_DESCRIPTOR),
                runlist: field(RUNLIST),
                runlist_base: field(RUNLIST_PRI_BASE),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn gr_fenced_channel_may_stay_resident_but_not_active() {
        assert_eq!(gr_channel_fence_quiet(0xc6), Ok(true));
        assert_eq!(gr_channel_fence_quiet(0x2), Ok(true));
        for bit in [3, 8, 9, 10, 11] {
            assert_eq!(gr_channel_fence_quiet(0xc6 | (1 << bit)), Ok(false));
        }
        for bit in [4, 5, 12] {
            assert_eq!(gr_channel_fence_quiet(0xc6 | (1 << bit)),
                Err(Error::Gsp("GR control channel fault in CHRAM")));
        }
        assert_eq!(gr_channel_fence_quiet(0xc4),
            Err(Error::Gsp("GR control channel disabled in CHRAM")));
    }

    #[test]
    fn gr_chram_requires_enable_and_distinguishes_busy_from_fault() {
        for state in [0, 1] {
            assert_eq!(gr_channel_ready(state), Err(Error::Gsp("GR control channel disabled in CHRAM")));
        }
        assert_eq!(gr_channel_ready(0x2), Ok(true));
        for bit in [2, 3, 6, 7, 8, 9, 10, 11] {
            assert_eq!(gr_channel_ready(0x2 | (1 << bit)), Ok(false));
        }
        for bit in [4, 5, 12] {
            assert_eq!(gr_channel_ready(0x2 | (1 << bit)), Err(Error::Gsp("GR control channel fault in CHRAM")));
        }
    }

    use super::*;

    #[test]
    fn gr_chram_samples_the_reserved_slot_once_and_rejects_unreadable_state() {
        struct Chram { state: u32, reads: u8 }

        impl Mmio for Chram {
            fn read(&mut self, offset: u32) -> u32 {
                match offset {
                    0x904004 => 0x91400b,
                    0x904010 => 0x80041000,
                    0x904014 => 0,
                    0x914080 => {
                        self.reads += 1;
                        self.state
                    }
                    _ => panic!("unexpected MMIO read"),
                }
            }

            fn write(&mut self, _: u32, _: u32) { panic!("CHRAM observation cannot write"); }
        }

        let chip = Chip::decode(0xb74000a1).unwrap();
        let route = GrRoute { index: 0, descriptor: 0x70, runlist: 0, runlist_base: 0x904000 };
        let mut io = Chram { state: 0x2, reads: 0 };
        let sample = route.ga104_channel_state(&mut io, chip, 32).unwrap();
        assert_eq!((sample, gr_channel_ready(sample), io.reads), (0x2, Ok(true), 1));
        assert!(route.ga104_channel_state(&mut io, chip, 2048).is_err());
        assert_eq!(io.reads, 1);
        io.state = u32::MAX;
        assert!(route.ga104_channel_state(&mut io, chip, 32).is_err());
        assert_eq!(io.reads, 2);
    }

    #[test]
    fn r535_device_page_separates_gr_and_ce_routes() {
        let mut bytes = [0u8; DEVICE_TABLE_BYTES];
        bytes[4..8].copy_from_slice(&3u32.to_le_bytes());
        for (slot, engine) in [1u32, 8, 11].into_iter().enumerate() {
            let start = HEADER + slot * ENTRY;
            bytes[start..start + 4].copy_from_slice(&(0x70 + slot as u32).to_le_bytes());
            bytes[start + 8..start + 12].copy_from_slice(&engine.to_le_bytes());
            bytes[start + 12..start + 16].copy_from_slice(&(slot as u32).to_le_bytes());
            bytes[start + 44..start + 48].copy_from_slice(&(0x904000 + slot as u32 * 0x400).to_le_bytes());
        }
        let page = DevicePage::parse(&bytes, 0).unwrap();
        let mut gr = page.gr_routes();
        assert_eq!(gr.next(), Some(GrRoute { index: 0, descriptor: 0x70, runlist: 0, runlist_base: 0x904000 }));
        assert_eq!(gr.next(), Some(GrRoute { index: 7, descriptor: 0x71, runlist: 1, runlist_base: 0x904400 }));
        assert_eq!(gr.next(), None);
        assert_eq!(page.copy_routes().next().unwrap().index, 2);
    }
}
