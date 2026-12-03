// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Owned preparation for a first GA104 offscreen GR fence and color target.
//!
//! The 4x4 target is a private page in the same host-owned VRAM epoch as the
//! initialized golden context. This module does not encode a draw or clear:
//! the accepted v7r3 R535 trace contains only a CE copy command stream.
//! The target, push and fence leases must survive a timeout until channel
//! retirement or device reset is independently verified.

use crate::{
    display_vram::GrVramReservation,
    gr_golden::{GoldenContext, PromotedGrChannel},
    gr_vm::MappedExtent,
    graphics_probe::{GraphicsFencePacket, AMPERE_B, PACKET_BYTES},
    pte::{Access, Aperture},
    rm::{self, GrScheduleReceipt, Session},
    Clock, Dma, Error, Mmio,
};
use core::{ops::Range, sync::atomic::{fence, Ordering}};

pub(crate) const PAGE: u64 = 4096;
pub const PIXELS: usize = 4 * 4;
pub const READBACK_BYTES: usize = PIXELS * 4;

/// A physical page reserved by the golden epoch's sole host VRAM allocator.
/// Dropping this receipt does not release the physical page from DisplayVram.
pub struct OffscreenTarget {
    reservation: GrVramReservation,
    gpu_va: u64,
}

impl OffscreenTarget {
    /// Reserve before borrowing `GoldenContext::lease()` for the child.
    pub fn reserve(golden: &mut GoldenContext<'_>, gpu_va: u64) -> Result<Self, Error> {
        valid_page_va(gpu_va)?;
        let reservation = golden.reserve_child_buffer(PAGE, PAGE)?;
        if reservation.extent().size != PAGE {
            return Err(Error::Gsp("offscreen VRAM page size changed"));
        }
        Ok(Self {
            reservation,
            gpu_va,
        })
    }

    pub fn physical(&self) -> Range<u64> {
        let extent = self.reservation.extent();
        extent.addr..extent.end()
    }

    pub fn gpu_va(&self) -> u64 {
        self.gpu_va
    }

    /// Separate mapping into the ordinary channel's VAS, with unprivileged
    /// local-video PTEs. The caller must stage and attach the resulting root.
    pub fn mapping(&self) -> MappedExtent {
        MappedExtent {
            gpu_va: self.gpu_va,
            backing: self.physical(),
            aperture: Aperture::LocalVideo,
            access: Access::ReadWrite,
            privileged: false,
        }
    }

    /// Initialize the unpublished target to zero and verify BAR0 readback.
    /// This is CPU staging, not a GPU clear or draw result.
    ///
    /// # Safety
    /// The caller exclusively owns this VRAM page and PRAMIN selector, and
    /// no engine can access the page before its VAS mapping is made live.
    pub unsafe fn stage_zero(
        &self,
        mmio: &mut impl Mmio,
        zero_page: &[u8; PAGE as usize],
    ) -> Result<(), Error> {
        if zero_page.iter().any(|byte| *byte != 0) {
            return Err(Error::Gsp("offscreen staging page is not zero"));
        }
        unsafe {
            crate::pramin::stage_page(
                mmio,
                self.physical(),
                self.reservation.extent().addr,
                zero_page,
            )
        }
    }
}

pub(crate) fn valid_page_va(va: u64) -> Result<(), Error> {
    if va == 0 || va % PAGE != 0 || !va.checked_add(PAGE).is_some_and(|end| end <= 1 << 40) {
        Err(Error::Gsp("invalid offscreen target GPU VA"))
    } else {
        Ok(())
    }
}

/// Correlated C797 object allocation, kept separate from golden C797 init.
/// A successful RM allocation still cannot prove a GR method executed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GraphicsObjectReceipt {
    client: u32,
    channel: u32,
    object: u32,
}

impl GraphicsObjectReceipt {
    pub fn client(self) -> u32 {
        self.client
    }
    pub fn channel(self) -> u32 {
        self.channel
    }
    pub fn object(self) -> u32 {
        self.object
    }

    /// Allocate C797 only after the golden lease admitted this child and RM
    /// acknowledged BIND, SCHEDULE and PROMOTE_CTX for the same channel.
    ///
    /// # Safety
    /// The caller retains the golden/child context, channel and VAS backing
    /// through ambiguous RPC results. No GPFIFO may be published here.
    pub unsafe fn allocate(
        session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio,
        clock: &mut impl Clock,
        promoted: PromotedGrChannel,
        scheduled: GrScheduleReceipt,
        object: u32,
    ) -> Result<Self, Error> {
        if !scheduled.matches_promoted(promoted) || !scheduled.valid_object_handle(object) {
            return Err(Error::Gsp(
                "C797 object lacks scheduled promoted GR channel",
            ));
        }
        let mut request = [0u8; rm::ALLOC_HDR];
        rm::alloc_request(
            &mut request,
            scheduled.client(),
            scheduled.channel(),
            object,
            AMPERE_B,
            &[],
        );
        let reply = session.call(mmio, clock, rm::FN_GSP_RM_ALLOC, &request)?;
        Self::acknowledge(&request, reply)
    }

    /// Validate the complete R535 `GSP_RM_ALLOC` reply for an ordinary C797
    /// object. The caller sends `request` through Session and retains every
    /// backing lease even when the reply is missing or malformed.
    pub fn acknowledge(request: &[u8; rm::ALLOC_HDR], reply: &[u8]) -> Result<Self, Error> {
        let rd = |at: usize| u32::from_le_bytes(reply[at..at + 4].try_into().unwrap());
        if reply.len() != rm::ALLOC_HDR
            || request[0..16] != reply[0..16]
            || u32::from_le_bytes(request[12..16].try_into().unwrap()) != AMPERE_B
            || u32::from_le_bytes(request[20..24].try_into().unwrap()) != 0
            || rd(20) != 0
        {
            return Err(Error::Gsp("uncorrelated C797 object allocation reply"));
        }
        let client = rd(0);
        let channel = rd(4);
        let object = rd(8);
        if client == 0 || channel == 0 || client == channel || object == 0
            || channel == object || object == client
        {
            return Err(Error::Gsp("invalid C797 object identity"));
        }
        if rd(16) != 0 {
            return Err(Error::Rm {
                what: AMPERE_B,
                status: rd(16),
            });
        }
        // The fresh ordinary child requires the complete parameterless v6 echo.
        if client == crate::rm_tree::CHILD_CLIENT && reply != request {
            return Err(Error::Gsp("fresh C797 allocation reply differs from request"));
        }
        Ok(Self { client, channel, object })
    }
}

/// Private coherent push/fence bytes plus a pinned local-video target. The
/// object and channel admission are checked before constructing any packet.
/// This type deliberately exposes no doorbell/publish operation.
pub struct OffscreenFence<'a> {
    target: OffscreenTarget,
    push: Dma<'a>,
    fence: Dma<'a>,
    packet: GraphicsFencePacket,
    channel: u32,
}

impl<'a> OffscreenFence<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        target: OffscreenTarget,
        push: Dma<'a>,
        fence: Dma<'a>,
        push_va: u64,
        fence_va: u64,
        classes: &[u32],
        promoted: PromotedGrChannel,
        scheduled: GrScheduleReceipt,
        object: GraphicsObjectReceipt,
        token: u32,
    ) -> Result<Self, Error> {
        if !scheduled.matches_promoted(promoted)
            || object.client != scheduled.client()
            || object.channel != scheduled.channel()
        {
            return Err(Error::Gsp("offscreen GR channel admission mismatch"));
        }
        if !private_dma_pages(push.bus, push.len(), fence.bus, fence.len()) {
            return Err(Error::Gsp("offscreen push/fence DMA not private pages"));
        }
        if fence.cpu.as_ptr().align_offset(core::mem::align_of::<u32>()) != 0 {
            return Err(Error::Gsp("offscreen fence CPU word is unaligned"));
        }
        valid_page_va(push_va)?;
        valid_page_va(fence_va)?;
        let target_va = target.gpu_va();
        if [push_va, fence_va].contains(&target_va) || push_va == fence_va {
            return Err(Error::Gsp("offscreen GPU VA aliases target or fence"));
        }
        let packet = GraphicsFencePacket::prepare(
            classes,
            push_va,
            push_va..push_va + PAGE,
            fence_va,
            fence_va..fence_va + PAGE,
            token,
        )?;
        if PACKET_BYTES > push.len() {
            return Err(Error::Gsp("GR packet exceeds push lease"));
        }
        let prepared = Self {
            target,
            push,
            fence,
            packet,
            channel: scheduled.channel(),
        };
        prepared.push.cpu.fill(0);
        prepared.fence.cpu.fill(0);
        write_packet(prepared.push.cpu, prepared.packet.words());
        Ok(prepared)
    }

    pub fn packet(&self) -> &GraphicsFencePacket {
        &self.packet
    }
    pub fn target(&self) -> &OffscreenTarget {
        &self.target
    }
    pub fn channel(&self) -> u32 {
        self.channel
    }
    pub fn push_bus(&self) -> u64 {
        self.push.bus
    }
    pub fn fence_bus(&self) -> u64 {
        self.fence.bus
    }
    pub fn fence_word(&self) -> u32 {
        let value = unsafe { core::ptr::read_volatile(self.fence.cpu.as_ptr().cast::<u32>()) };
        fence(Ordering::Acquire);
        u32::from_le(value)
    }
}

fn private_dma_pages(push: u64, push_len: usize, fence: u64, fence_len: usize) -> bool {
    push != 0
        && fence != 0
        && push % PAGE == 0
        && fence % PAGE == 0
        && push_len == PAGE as usize
        && fence_len == PAGE as usize
        && push.checked_add(PAGE).is_some_and(|end| end <= 1 << 47)
        && fence.checked_add(PAGE).is_some_and(|end| end <= 1 << 47)
        && !(push < fence + PAGE && fence < push + PAGE)
}

fn write_packet(bytes: &mut [u8], words: &[u32]) {
    for (i, word) in words.iter().enumerate() {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c797_reply_requires_full_correlated_success() {
        let mut req = [0u8; rm::ALLOC_HDR];
        rm::alloc_request(
            &mut req,
            crate::rm_tree::CHILD_CLIENT,
            0xf1f0_0020,
            0xc797_0020,
            AMPERE_B,
            &[],
        );
        let mut reply = req;
        let ack = GraphicsObjectReceipt::acknowledge(&req, &reply).unwrap();
        assert_eq!(ack.channel(), 0xf1f0_0020);
        assert_eq!(ack.client(), crate::rm_tree::CHILD_CLIENT);
        reply[..4].copy_from_slice(&rm::CLIENT.to_le_bytes());
        assert!(GraphicsObjectReceipt::acknowledge(&req, &reply).is_err());
        reply = req;
        reply[16..20].copy_from_slice(&31u32.to_le_bytes());
        assert_eq!(
            GraphicsObjectReceipt::acknowledge(&req, &reply),
            Err(Error::Rm {
                what: AMPERE_B,
                status: 31
            })
        );
        reply = req;
        reply[8] = 1;
        assert!(GraphicsObjectReceipt::acknowledge(&req, &reply).is_err());
        assert!(GraphicsObjectReceipt::acknowledge(&req, &req[..31]).is_err());
    }

    #[test]
    fn ordinary_c797_allocations_match_both_v6_windows() {
        macro_rules! snapshot {
            ($name:literal) => {
                include_bytes!(concat!(
                    "../../../docs/handoff/data/x17_r535_ventoy_v6/hardware_x17_deec2a70/",
                    "v6-deec2a70-ba4d-4695-bf34-422a8c510a64/", $name
                ))
            };
        }
        let pairs = [
            (0x2114, 0x216c, crate::rm_tree::CHILD_CLIENT, 0xf1f0_0010, 0xbeff_003d),
            (0x4540, 0x4598, 0xc1d0_0006, 0xf1f0_0010, 0xbeff_003d),
            (0x5ac8, 0x5b20, 0xc1d0_0006, 0xf1f0_0018, 0xbf07_003d),
        ];
        for capture in [snapshot!("control.bin"), snapshot!("copy.bin")] {
            for (req_at, reply_at, client, channel, object) in pairs {
                let body = |at| &capture[at + 56..at + 56 + rm::ALLOC_HDR];
                let mut request = [0; rm::ALLOC_HDR];
                rm::alloc_request(&mut request, client, channel, object, AMPERE_B, &[]);
                assert_eq!(body(req_at), request);
                assert_eq!(body(reply_at), request);
                assert_eq!(&capture[reply_at + 40..reply_at + 48], &[0; 8]);
                assert_eq!(GraphicsObjectReceipt::acknowledge(&request, body(reply_at)),
                    Ok(GraphicsObjectReceipt { client, channel, object }));
            }
        }
        let (_, _, client, _, object) = pairs[0];
        let mut request = [0; rm::ALLOC_HDR];
        rm::alloc_request(&mut request, client, 0xf1f0_0020, object, AMPERE_B, &[]);
        for at in [24, 28] {
            let mut reply = request;
            reply[at] = 1;
            assert!(GraphicsObjectReceipt::acknowledge(&request, &reply).is_err());
        }
        request[..4].copy_from_slice(&rm::CLIENT.to_le_bytes());
        let mut boot_reply = request;
        boot_reply[28] = 1;
        assert!(GraphicsObjectReceipt::acknowledge(&request, &boot_reply).is_ok());
    }

    #[test]
    fn four_by_four_target_is_one_page_and_va_is_bounded() {
        assert_eq!(READBACK_BYTES, 64);
        assert!(valid_page_va(0x0070_0000).is_ok());
        assert!(valid_page_va(0).is_err());
        assert!(valid_page_va((1 << 40) - PAGE).is_ok());
        assert!(valid_page_va(1 << 40).is_err());
        assert!(valid_page_va(0x0070_0001).is_err());
    }

    #[test]
    fn push_and_fence_require_disjoint_pinned_pages() {
        assert!(private_dma_pages(0x5000_0000, 4096, 0x5000_1000, 4096));
        assert!(!private_dma_pages(0x5000_0000, 4096, 0x5000_0000, 4096));
        assert!(!private_dma_pages(0x5000_0000, 4095, 0x5000_1000, 4096));
        assert!(!private_dma_pages(0x5000_0001, 4096, 0x5000_1000, 4096));
        assert!(!private_dma_pages(
            u64::MAX & !(PAGE - 1),
            4096,
            0x5000_1000,
            4096
        ));
    }

    #[test]
    fn prepared_noop_fence_bytes_match_packet_words() {
        let packet = GraphicsFencePacket::prepare(
            &[AMPERE_B],
            0x0060_5000,
            0x0060_5000..0x0060_6000,
            0x0060_6000,
            0x0060_6000..0x0060_7000,
            7,
        )
        .unwrap();
        let mut page = [0xa5; 4096];
        page.fill(0);
        write_packet(&mut page, packet.words());
        assert_eq!(&page[..4], &0x2001_0000u32.to_le_bytes());
        assert_eq!(&page[4..8], &AMPERE_B.to_le_bytes());
        assert_eq!(
            &page[PACKET_BYTES - 4..PACKET_BYTES],
            &0x2000u32.to_le_bytes()
        );
        assert!(page[PACKET_BYTES..].iter().all(|byte| *byte == 0));
    }
}
