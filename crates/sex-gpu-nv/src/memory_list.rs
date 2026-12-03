// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! R535 GSP `ALLOC_MEMORY` (function 4) for an already owned VRAM range.
//!
//! This registers physical pages with GSP-RM; it does not allocate or reserve
//! VRAM. The caller must first own an unreserved framebuffer extent and must
//! keep it owned until a correlated FREE or full GPU reset.
//!
//! Layout: NVIDIA 535.113.01 `rpc_alloc_memory_v13_01` and `pte_desc`;
//! field choices: Nouveau v6.13 `r535.c:fbsr_memlist` for VIDMEM.

use crate::{display_vram::{CopyVramReservation, COPY_BATCH_BYTES}, layout::Range,
    rm::{self, FreeReply, Session}, wr32, wr64, Clock, Error, Mmio};

pub const FUNCTION: u32 = 4;
pub const CLASS: u32 = 0x82; // NV01_MEMORY_LIST_FBMEM
pub const COPY_HANDLE: u32 = 0x8200_c001;
pub const PAGE_BYTES: u64 = 4096;
pub const MAX_PAGES: usize = 8; // bounded 32 KiB laboratory registration
pub const FIXED_BYTES: usize = 56; // first PTE after 8-byte-aligned pte_desc
pub const MAX_BYTES: usize = FIXED_BYTES + MAX_PAGES * 8;

// NVOS02: CONTIGUOUS=0 in bits 7:4, VIDMEM=2 in bits 11:8,
// NO_MAP=1 in bits 31:30.
const FLAGS: u32 = (2 << 8) | (1 << 30);
const FORMAT: u32 = 6; // NV_MMU_PTE_KIND_GENERIC_MEMORY

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Registration {
    pub client: u32,
    pub device: u32,
    pub memory: u32,
    pub physical: u64,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// Function and success status were correlated by the enclosing RPC layer;
    /// no body was returned. This does not attest physical ownership.
    Acknowledged,
    /// The reply echoed the exact registration request.
    Echoed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyError {
    InvalidRequest(Error),
    Length { expected: usize, actual: usize },
    EchoMismatch { offset: usize },
}

/// A successful registration of the copy batch. The host allocator remains
/// the physical owner. This object never issues FREE on drop.
pub struct RegisteredCopyVram {
    reservation: CopyVramReservation,
    next_page: u64,
    free_state: FreeState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreeState {
    Registered,
    /// An RM_FREE was sent. A transport error or header-only reply cannot
    /// prove whether GSP removed the handle; never resend it in this epoch.
    Uncertain,
    /// RM echoed the exact client and class-0x82 memory handle.
    Identified,
}

/// A single-use page from the retained RM registration. Dropping this page
/// does not return it to the allocator or free its registration.
pub struct RegisteredCopyPage(Range);

impl RegisteredCopyPage {
    pub fn extent(&self) -> Range { self.0 }
}

impl RegisteredCopyVram {
    pub fn extent(&self) -> Range { self.reservation.extent() }
    pub fn free_state(&self) -> FreeState { self.free_state }

    /// Claim the next unused physical page in this registered extent.
    pub fn reserve_page(&mut self) -> Result<RegisteredCopyPage, Error> {
        if self.free_state != FreeState::Registered {
            return Err(Error::Gsp("VRAM copy registration is retiring"));
        }
        let extent = self.extent();
        let next = self.next_page + PAGE_BYTES;
        if next > extent.size {
            return Err(Error::Gsp("registered copy VRAM pages exhausted"));
        }
        let page = Range { addr: extent.addr + self.next_page, size: PAGE_BYTES };
        self.next_page = next;
        Ok(RegisteredCopyPage(page))
    }

    /// Register the reserved batch under the dedicated copy handle.
    ///
    /// # Safety
    /// Use the same fresh R535 GPU generation as the reservation, with an
    /// unused copy handle. Keep the host owner pinned through reset on every
    /// outcome. Do not free a registration used by a live or uncertain VAS.
    pub unsafe fn register(
        session: &mut Session<'_, '_>, mmio: &mut impl Mmio, clock: &mut impl Clock,
        reservation: CopyVramReservation,
    ) -> Result<(Self, Reply), Error> {
        let extent = reservation.extent();
        if extent.size != COPY_BATCH_BYTES || session.first_fault().is_some() {
            return Err(Error::Gsp("unqualified VRAM copy registration"));
        }
        let registration = Registration {
            client: rm::CLIENT, device: rm::DEVICE, memory: COPY_HANDLE,
            physical: extent.addr, bytes: extent.size,
        };
        let mut request = [0; MAX_BYTES];
        let len = registration.encode(&mut request)?;
        let reply = session.call(mmio, clock, FUNCTION, &request[..len])?;
        let shape = registration.decode_reply(reply)
            .map_err(|_| Error::Gsp("uncorrelated VRAM memory-list reply"))?;
        if session.first_fault().is_some() {
            return Err(Error::Gsp("RM fault during VRAM copy registration"));
        }
        Ok((Self { reservation, next_page: 0, free_state: FreeState::Registered }, shape))
    }

    /// Request RM_FREE for the dedicated class-0x82 registration once. An
    /// identified reply confirms only the RM handle, not GPU or PCI idleness.
    /// The host-owned VRAM extent remains reserved after every reply shape.
    ///
    /// # Safety
    /// The caller must own the original client and GPU epoch, have retired
    /// every VAS and channel that can reference this registration, and have
    /// independently established that GPU and PCI DMA are drained. Keep the
    /// host reservation pinned through a qualified reset even on success.
    pub unsafe fn request_free_after_vas_retirement(
        &mut self, session: &mut Session<'_, '_>, mmio: &mut impl Mmio,
        clock: &mut impl Clock,
    ) -> Result<FreeReply, Error> {
        if self.free_state != FreeState::Registered {
            return Err(Error::Gsp("VRAM copy registration FREE already attempted"));
        }
        if session.first_fault().is_some() {
            return Err(Error::Gsp("RM fault before VRAM copy registration FREE"));
        }
        // Mark uncertain before submitting: a timeout must not permit replay.
        self.free_state = FreeState::Uncertain;
        let reply = session.free_receipt(mmio, clock, rm::CLIENT, COPY_HANDLE)?;
        if session.first_fault().is_some() {
            self.free_state = FreeState::Uncertain;
            return Err(Error::Gsp("RM fault during VRAM copy registration FREE"));
        }
        match reply {
            FreeReply::Object { client: rm::CLIENT, object: COPY_HANDLE } => {
                self.free_state = FreeState::Identified;
                Ok(reply)
            }
            _ => Err(Error::Gsp("copy VRAM registration FREE missing correlated object receipt")),
        }
    }
}

impl Registration {
    fn pages(self) -> Result<usize, Error> {
        if self.client == 0 || self.device == 0 || self.memory == 0
            || self.physical % PAGE_BYTES != 0 || self.bytes == 0
            || self.bytes % PAGE_BYTES != 0
            || self.physical.checked_add(self.bytes).is_none()
        {
            return Err(Error::Gsp("invalid VRAM memory-list registration"));
        }
        let pages = self.bytes / PAGE_BYTES;
        if pages > MAX_PAGES as u64 {
            return Err(Error::Gsp("VRAM memory-list exceeds smoke-test bound"));
        }
        Ok(pages as usize)
    }

    pub fn encoded_bytes(self) -> Result<usize, Error> {
        Ok(FIXED_BYTES + self.pages()? * 8)
    }

    /// Encode only the RPC body. Pass it to `Session::call(FUNCTION, body)`
    /// after separately proving that `physical..physical+bytes` is owned.
    pub fn encode(self, out: &mut [u8]) -> Result<usize, Error> {
        let pages = self.pages()?;
        let len = FIXED_BYTES + pages * 8;
        if out.len() < len {
            return Err(Error::BufferTooSmall { need: len, have: out.len() });
        }
        out[..len].fill(0);
        wr32(out, 0, self.client);
        wr32(out, 4, self.device);
        wr32(out, 8, self.memory);
        wr32(out, 12, CLASS);
        wr32(out, 16, FLAGS);
        // pteAdjust=0 at 20, format at 24, padding at 28.
        wr32(out, 24, FORMAT);
        wr64(out, 32, self.bytes);
        wr32(out, 40, pages as u32);
        // 44..47 pads pte_desc to 8 bytes. Its bitfield starts at 48;
        // 52..55 pads the first NvU64 PTE to 8 bytes.
        wr32(out, 48, (pages as u32) << 16);
        for i in 0..pages {
            wr64(out, FIXED_BYTES + i * 8, (self.physical >> 12) + i as u64);
        }
        Ok(len)
    }

    /// Decode a successful function-4 reply after the RPC layer checked its
    /// function and result. Never interpret a request echo as new VRAM custody.
    pub fn decode_reply(self, body: &[u8]) -> Result<Reply, ReplyError> {
        let mut expected = [0; MAX_BYTES];
        let len = self.encode(&mut expected).map_err(ReplyError::InvalidRequest)?;
        if body.is_empty() {
            return Ok(Reply::Acknowledged);
        }
        if body.len() != len {
            return Err(ReplyError::Length { expected: len, actual: body.len() });
        }
        if let Some(offset) = body.iter().zip(&expected).position(|(actual, expected)| actual != expected) {
            return Err(ReplyError::EchoMismatch { offset });
        }
        Ok(Reply::Echoed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{rd32, rd64};

    fn one_page() -> Registration {
        Registration { client: 0xc1d0_0001, device: 0xde1d_0000,
            memory: 0x8200_0001, physical: 0x1000_0000, bytes: PAGE_BYTES }
    }

    #[test]
    fn encodes_nouveau_r535_vidmem_registration() {
        let mut body = [0xff; MAX_BYTES];
        let n = one_page().encode(&mut body).unwrap();
        assert_eq!(n, 64);
        assert_eq!(rd32(&body, 0), Some(0xc1d0_0001));
        assert_eq!(rd32(&body, 4), Some(0xde1d_0000));
        assert_eq!(rd32(&body, 8), Some(0x8200_0001));
        assert_eq!(rd32(&body, 12), Some(CLASS));
        assert_eq!(rd32(&body, 16), Some(0x4000_0200));
        assert_eq!(rd32(&body, 20), Some(0));
        assert_eq!(rd32(&body, 24), Some(6));
        assert_eq!(rd32(&body, 28), Some(0));
        assert_eq!(rd64(&body, 32), Some(4096));
        assert_eq!(rd32(&body, 40), Some(1));
        assert_eq!(rd32(&body, 44), Some(0));
        assert_eq!(rd32(&body, 48), Some(1 << 16));
        assert_eq!(rd32(&body, 52), Some(0));
        assert_eq!(rd64(&body, 56), Some(0x10000));
        assert_eq!(body[64], 0xff); // caller's unused tail is untouched
        assert_eq!(one_page().decode_reply(&body[..n]), Ok(Reply::Echoed));
        assert_eq!(one_page().decode_reply(&[]), Ok(Reply::Acknowledged));
    }

    #[test]
    fn contiguous_pages_and_bounds() {
        let mut body = [0; MAX_BYTES];
        let reg = Registration { bytes: 3 * PAGE_BYTES, ..one_page() };
        assert_eq!(reg.encode(&mut body), Ok(80));
        assert_eq!(rd64(&body, 56), Some(0x10000));
        assert_eq!(rd64(&body, 64), Some(0x10001));
        assert_eq!(rd64(&body, 72), Some(0x10002));
        assert_eq!(rd32(&body, 48), Some(3 << 16));
        assert_eq!(Registration { bytes: 9 * PAGE_BYTES, ..one_page() }.encode(&mut body),
            Err(Error::Gsp("VRAM memory-list exceeds smoke-test bound")));
        assert_eq!(Registration { physical: 1, ..one_page() }.encode(&mut body),
            Err(Error::Gsp("invalid VRAM memory-list registration")));
        assert_eq!(Registration { physical: u64::MAX & !4095, ..one_page() }.encode(&mut body),
            Err(Error::Gsp("invalid VRAM memory-list registration")));
    }

    #[test]
    fn rejects_short_buffer_and_mismatched_echo() {
        let mut short = [0; FIXED_BYTES];
        assert_eq!(one_page().encode(&mut short),
            Err(Error::BufferTooSmall { need: 64, have: FIXED_BYTES }));
        let mut body = [0; MAX_BYTES];
        let n = one_page().encode(&mut body).unwrap();
        assert_eq!(one_page().decode_reply(&body[..FIXED_BYTES]),
            Err(ReplyError::Length { expected: n, actual: FIXED_BYTES }));
        assert_eq!(one_page().decode_reply(&body[..n + 1]),
            Err(ReplyError::Length { expected: n, actual: n + 1 }));
        body[56] ^= 1;
        assert_eq!(one_page().decode_reply(&body[..n]),
            Err(ReplyError::EchoMismatch { offset: 56 }));
        body[8] ^= 1;
        assert_eq!(one_page().decode_reply(&body[..n]),
            Err(ReplyError::EchoMismatch { offset: 8 }));
        assert_eq!(Registration { memory: 0, ..one_page() }.decode_reply(&[]),
            Err(ReplyError::InvalidRequest(Error::Gsp("invalid VRAM memory-list registration"))));
    }
}
