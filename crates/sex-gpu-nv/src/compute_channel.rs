// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Host-only GR channel allocation boundary for a private R535 compute VAS.
//! The 360-byte ALLOC layout is NVIDIA 535.113.01 alloc_channel.h; GR engine
//! types 1..=8 and FIFO routing follow gpu_engine_type.h and Nouveau r535.c.

use core::ops::Range;
use crate::{channel::{CopyChannel, HostChannelReservation, PARAM_BYTES},
    compute_probe::Windows, copy_vm::Mapping, external_vas::ExternalVas,
    fifo::GrRoute, pte::{self, Access, Aperture}, Error};

const PAGE: u64 = 4096;

/// Inputs still owned by the caller. A preparation receipt does not prove
/// mappings have been staged or that their physical leases remain pinned.
pub struct GrChannel {
    pub channel_id: u16,
    pub runqueue: u8,
    pub ring_va: Range<u64>,
    pub aperture: Aperture,
    pub instance: Range<u64>,
    pub userd_page: Range<u64>,
    pub method_dma: Range<u64>,
    pub reported_method_bytes: u32,
}

/// Validate that the proposed private page table covers all command inputs,
/// output/scratch/fence, and the channel's GPFIFO ring. Every page must have
/// one valid 4 KiB leaf. This checks the *plan*, not GPU visibility or leases.
pub fn validate_mapped_windows(
    mappings: &[Mapping], windows: &Windows, ring: &Range<u64>,
) -> Result<(), Error> {
    let ranges = [
        (&windows.program, false), (&windows.root, false),
        (&windows.qmd, false), (&windows.scratch, true), (&windows.output, true),
        (&windows.push, false), (&windows.fence, true), (ring, true),
    ];
    let window_base = windows.program.start & !((1u64 << 21) - 1);
    if mappings.len() > 512 { return Err(Error::Gsp("too many GR page mappings")); }
    for (range, writable) in ranges {
        if range.start == 0 || range.start % PAGE != 0 || range.end <= range.start
            || range.end % PAGE != 0 || range.end > (1u64 << 40)
            || range.start < window_base || range.end > window_base + (1u64 << 21) {
            return Err(Error::Gsp("invalid GR mapped window"));
        }
        let mut va = range.start;
        while va < range.end {
            let mut found = false;
            for map in mappings {
                if map.va == va {
                    if found || writable && map.access != Access::ReadWrite
                        || pte::copy_leaf(map.aperture, map.backing.clone(), map.page, map.access).is_none() {
                        return Err(Error::Gsp("invalid GR page mapping"));
                    }
                    found = true;
                }
            }
            if !found { return Err(Error::Gsp("unmapped GR page")); }
            va += PAGE;
        }
    }
    for (index, (a, _)) in ranges.iter().enumerate() {
        if ranges.iter().skip(index + 1).any(|(b, _)| a.start < b.end && b.start < a.end) {
            return Err(Error::Gsp("overlapping GR windows"));
        }
    }
    Ok(())
}

impl GrChannel {
    /// Prepare ALLOC_CHANNEL bytes only if this route and channel ID match a
    /// host reservation, the VAS is attached, and the page plan covers all
    /// compute inputs. No RPC, USERD write, GPFIFO publication, or DMA retire.
    pub fn prepare(
        &self, vas: &ExternalVas, reservation: &HostChannelReservation,
        route: &GrRoute, mappings: &[Mapping], windows: &Windows,
    ) -> Result<[u8; PARAM_BYTES], Error> {
        let vas_handle = vas.attached_handle()
            .ok_or(Error::Gsp("GR VAS root is not attached"))?;
        self.encode_for_vas(vas_handle, reservation, route, mappings, windows)
    }

    pub(crate) fn encode_for_vas(
        &self, vas_handle: u32, reservation: &HostChannelReservation,
        route: &GrRoute, mappings: &[Mapping], windows: &Windows,
    ) -> Result<[u8; PARAM_BYTES], Error> {
        if route.index > 7 { return Err(Error::Gsp("invalid GR route index")); }
        let engine = 1 + route.index;
        if reservation.id != self.channel_id || reservation.engine != engine
            || reservation.gr_route.as_ref() != Some(route) {
            return Err(Error::Gsp("GR reservation does not match route"));
        }
        validate_mapped_windows(mappings, windows, &self.ring_va)?;
        CopyChannel {
            va_space: vas_handle, channel_id: self.channel_id,
            runqueue: self.runqueue, copy_engine_type: engine,
            ring_va: self.ring_va.clone(), aperture: self.aperture,
            instance: self.instance.clone(), userd_page: self.userd_page.clone(),
            method_dma: self.method_dma.clone(),
            reported_method_bytes: self.reported_method_bytes,
        }.encode_for_engine(1..=8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows() -> Windows {
        Windows { program: 0x100000..0x101000, root: 0x110000..0x111000,
            qmd: 0x120000..0x121000, scratch: 0x130000..0x131000,
            output: 0x140000..0x141000, push: 0x150000..0x151000,
            fence: 0x160000..0x161000 }
    }
    fn maps(w: &Windows) -> [Mapping; 8] {
        let va = [w.program.start, w.root.start, w.qmd.start, w.scratch.start,
            w.output.start, w.push.start, w.fence.start, 0x170000];
        core::array::from_fn(|n| Mapping { va: va[n],
            aperture: Aperture::CoherentSystem,
            backing: (0x50000000 + n as u64 * PAGE)..(0x50000000 + (n as u64 + 1) * PAGE),
            page: 0x50000000 + n as u64 * PAGE, access: Access::ReadWrite })
    }
    fn channel() -> GrChannel {
        GrChannel { channel_id: 16, runqueue: 0, ring_va: 0x170000..0x171000,
            aperture: Aperture::CoherentSystem, instance: 0x50010000..0x50011000,
            userd_page: 0x50011000..0x50012000,
            method_dma: 0x50012000..0x50013400, reported_method_bytes: 0x1400 }
    }
    #[test]
    fn mapped_plan_requires_every_writable_page_and_disjoint_ring() {
        let w = windows(); let mut m = maps(&w);
        assert!(validate_mapped_windows(&m, &w, &channel().ring_va).is_ok());
        m[6].access = Access::ReadOnly;
        assert!(validate_mapped_windows(&m, &w, &channel().ring_va).is_err());
        m[6].access = Access::ReadWrite;
        m[6].va += PAGE;
        assert!(validate_mapped_windows(&m, &w, &channel().ring_va).is_err());
        assert!(validate_mapped_windows(&maps(&w), &w, &w.program).is_err());
    }
    #[test]
    fn gr_codec_matches_r535_offsets_and_rejects_wrong_route() {
        let w = windows(); let m = maps(&w);
        let route = GrRoute { index: 0, descriptor: 0x70, runlist: 2, runlist_base: 0x904000 };
        let reservation = HostChannelReservation { id: 16, engine: 1, gr_route: Some(route) };
        let encoded = channel().encode_for_vas(0xf1f20001, &reservation, &route, &m, &w).unwrap();
        assert_eq!(u32::from_le_bytes(encoded[128..132].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(encoded[28..32].try_into().unwrap()), 0xf1f20001);
        assert_eq!(u64::from_le_bytes(encoded[8..16].try_into().unwrap()), 0x170000);
        assert_eq!(u32::from_le_bytes(encoded[16..20].try_into().unwrap()), 512);
        assert!(channel().encode_for_vas(0xf1f20001, &reservation,
            &GrRoute { index: 1, ..route }, &m, &w).is_err());
        assert!(channel().encode_for_vas(0xf1f20001, &reservation,
            &GrRoute { runlist_base: 0x908000, ..route }, &m, &w).is_err());
    }
}
