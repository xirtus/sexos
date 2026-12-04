// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Opt-in R535 VRAM allocation experiment for the native GSP transport.
//!
//! NVIDIA 535.113.01 nv_gpu_ops.c uses NV01_MEMORY_LOCAL_USER with
//! NV_MEMORY_ALLOCATION_PARAMS and reads the physical offset for contiguous
//! VIDMEM. video_mem.c derives that offset in the AT_GPU domain. Those sources
//! describe the CPU RM API. Support for this class over direct GSP_RM_ALLOC
//! needs a full allocation receipt from the running firmware.

use crate::display_vram::COPY_BATCH_BYTES;
use crate::layout::Range;
use crate::rm::{self, Session};
use crate::{rd32, rd64, wr32, wr64, Clock, Error, Mmio};

const CLASS: u32 = 0x0040;
const COPY_VRAM_HANDLE: u32 = 0x0040_c001;
const PARAM_BYTES: usize = 120;
const FRAME_BYTES: usize = rm::ALLOC_HDR + PARAM_BYTES;
const SIZE: usize = 64;
const OFFSET: usize = 80;
const LIMIT: usize = 88;
const ATTR: usize = 24;
const ATTR_MASK: u32 = 0x3f << 23;
const ATTR_CONTIGUOUS_VIDMEM_4K: u32 = (2 << 27) | (1 << 23);
const HEAP_OWNER_RM_KERNEL_CLIENT: u32 = 0xdeaf_000a;
const PAGE: u64 = crate::copy_vm::PAGE_BYTES as u64;
// Local PRAMIN addressing and the existing copy probe use this ceiling.
const ADDRESS_CEILING: u64 = 1 << 37;

#[derive(Debug, Default)]
enum State {
    #[default]
    Fresh,
    AllocationUncertain,
    Allocated(Range),
    RetirementUncertain { _extent: Range },
    Retired,
}

/// Custody of the dedicated RM handle for one private 32 KiB allocation.
/// Keep this owner after an uncertain result. Allocation never retries or
/// implicitly frees a handle.
#[derive(Debug, Default)]
pub struct CopyVramAllocation {
    state: State,
}

/// Exact client and dedicated object acknowledged by RM FREE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NeverBoundRetirement {
    pub client: u32,
    pub handle: u32,
}

impl CopyVramAllocation {
    pub fn handle(&self) -> u32 { COPY_VRAM_HANDLE }

    pub fn extent(&self) -> Option<Range> {
        match self.state {
            State::Allocated(extent) => Some(extent),
            _ => None,
        }
    }

    /// Ask the current R535 RM session for contiguous linear VRAM.
    ///
    /// # Safety
    /// Reserve this object's dedicated handle in the session's client before
    /// attempting allocation. Use a single owner for the lifetime of that
    /// handle. The caller supplies the trusted framebuffer size for this RM
    /// generation and must retain the owner and any backing through verified
    /// retirement or full reset. Never reuse a handle with an uncertain result.
    pub unsafe fn allocate(
        &mut self, session: &mut Session<'_, '_>, io: &mut impl Mmio, clock: &mut impl Clock,
        framebuffer_bytes: u64,
    ) -> Result<(), Error> {
        let request = self.begin(framebuffer_bytes)?;
        let reply = session.call(io, clock, rm::FN_GSP_RM_ALLOC, &request)?;
        self.accept(reply, &request, framebuffer_bytes)
    }

    /// Explicitly retire a verified, never-bound VRAM allocation.
    ///
    /// # Safety
    /// Use the same RM generation and client as allocation. The caller must
    /// ensure that the object and physical extent have never been bound,
    /// mapped, or submitted to hardware and that no one can use the extent
    /// during or after retirement.
    pub unsafe fn retire_never_bound(
        &mut self, session: &mut Session<'_, '_>, io: &mut impl Mmio, clock: &mut impl Clock,
    ) -> Result<NeverBoundRetirement, Error> {
        let Some(extent) = self.extent() else {
            return Err(Error::Gsp("no verified copy VRAM allocation available for retirement"));
        };
        // Hide the extent from users and retain custody before publishing FREE.
        // Even an ambiguous reply leaves this owner terminal and non-reusable.
        self.state = State::RetirementUncertain { _extent: extent };
        if session.first_fault().is_some() {
            return Err(Error::Gsp("RM fault before copy VRAM FREE"));
        }
        let handle = self.handle();
        match session.free_receipt(io, clock, rm::CLIENT, handle)? {
            rm::FreeReply::Object { client, object } if (client, object) == (rm::CLIENT, handle) => {
                if session.first_fault().is_some() {
                    return Err(Error::Gsp("RM fault during copy VRAM FREE"));
                }
                self.state = State::Retired;
                Ok(NeverBoundRetirement { client, handle })
            }
            _ => Err(Error::Gsp("copy VRAM FREE missing correlated object receipt")),
        }
    }

    fn begin(&mut self, framebuffer_bytes: u64) -> Result<[u8; FRAME_BYTES], Error> {
        if !matches!(self.state, State::Fresh) {
            return Err(Error::Gsp("copy VRAM allocation already attempted"));
        }
        if framebuffer_bytes < COPY_BATCH_BYTES {
            return Err(Error::Gsp("framebuffer too small for copy VRAM allocation"));
        }

        let mut params = [0; PARAM_BYTES];
        wr32(&mut params, 0, HEAP_OWNER_RM_KERNEL_CLIENT);
        // IMAGE, uncached, default alignment, no fixed-address or virtual allocation.
        wr32(&mut params, ATTR, ATTR_CONTIGUOUS_VIDMEM_4K);
        wr64(&mut params, SIZE, COPY_BATCH_BYTES);
        // The offset input is ignored without FIXED_ADDRESS_ALLOCATE. Poison it
        // so a request echo cannot masquerade as a valid allocation at offset 0.
        wr64(&mut params, OFFSET, u64::MAX);

        let mut request = [0; FRAME_BYTES];
        rm::alloc_request(&mut request, rm::CLIENT, rm::SUBDEVICE, self.handle(), CLASS, &params);
        self.state = State::AllocationUncertain;
        Ok(request)
    }

    fn accept(
        &mut self, reply: &[u8], request: &[u8; FRAME_BYTES], framebuffer_bytes: u64,
    ) -> Result<(), Error> {
        if reply.len() != FRAME_BYTES || reply[..16] != request[..16]
            || reply[20..rm::ALLOC_HDR] != request[20..rm::ALLOC_HDR]
        {
            return Err(Error::Gsp("unexpected copy VRAM allocation reply"));
        }
        let status = rd32(reply, 16).unwrap();
        if status != 0 {
            return Err(Error::Rm { what: CLASS, status });
        }

        let params = &reply[rm::ALLOC_HDR..];
        let addr = rd64(params, OFFSET).unwrap();
        let size = rd64(params, SIZE).unwrap();
        if rd32(params, ATTR).unwrap() & ATTR_MASK != ATTR_CONTIGUOUS_VIDMEM_4K
            || size != COPY_BATCH_BYTES || rd64(params, LIMIT) != Some(COPY_BATCH_BYTES - 1)
            || addr % PAGE != 0
            || !addr.checked_add(size).is_some_and(|end| end <= framebuffer_bytes.min(ADDRESS_CEILING))
        {
            return Err(Error::Gsp("unverified copy VRAM allocation extent"));
        }
        self.state = State::Allocated(Range { addr, size });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FB: u64 = 8 << 30;

    fn receipt(mut request: [u8; FRAME_BYTES], addr: u64) -> [u8; FRAME_BYTES] {
        wr64(&mut request, rm::ALLOC_HDR + OFFSET, addr);
        wr64(&mut request, rm::ALLOC_HDR + LIMIT, 0x7fff);
        request
    }

    #[test]
    fn exact_request_and_distinct_return_at_zero() {
        let mut owner = CopyVramAllocation::default();
        let request = owner.begin(FB).unwrap();
        let mut expected = [0u8; 152];
        expected[..24].copy_from_slice(&[
            1, 0, 0xd0, 0xc1, 0, 0, 0x1d, 0x5d, 1, 0xc0, 0x40, 0,
            0x40, 0, 0, 0, 0, 0, 0, 0, 120, 0, 0, 0,
        ]);
        expected[32..36].copy_from_slice(&[0x0a, 0, 0xaf, 0xde]);
        expected[56..60].copy_from_slice(&[0, 0, 0x80, 0x10]);
        expected[96..104].copy_from_slice(&0x8000u64.to_le_bytes());
        expected[112..120].fill(0xff);
        assert_eq!(request, expected);

        assert!(owner.accept(&request, &request, FB).is_err());
        assert!(owner.extent().is_none());
        assert!(owner.begin(FB).is_err());
        let mut owner = CopyVramAllocation::default();
        owner.begin(FB).unwrap();
        owner.accept(&receipt(request, 0), &request, FB).unwrap();
        assert_eq!(owner.extent(), Some(Range { addr: 0, size: 0x8000 }));
        assert!(owner.begin(FB).is_err());
    }

    #[test]
    fn rejects_uncorrelated_and_unverified_extents() {
        for byte in [0, 4, 8, 12, 20, 24, 28, 59, 97, 120] {
            let mut owner = CopyVramAllocation::default();
            let request = owner.begin(FB).unwrap();
            let mut reply = receipt(request, FB - 0x8000);
            reply[byte] ^= 1;
            assert!(owner.accept(&reply, &request, FB).is_err(), "offset {byte}");
            assert!(owner.extent().is_none());
        }
        for address in [1, FB - 0x7000, u64::MAX] {
            let mut owner = CopyVramAllocation::default();
            let request = owner.begin(FB).unwrap();
            assert!(owner.accept(&receipt(request, address), &request, FB).is_err());
            assert!(owner.extent().is_none());
        }
    }

    #[test]
    fn requires_full_reply_and_rm_success() {
        let mut owner = CopyVramAllocation::default();
        assert!(owner.begin(0x7fff).is_err());
        let request = owner.begin(FB).unwrap();
        let mut reply = receipt(request, FB - 0x8000);
        assert!(owner.accept(&reply[..rm::ALLOC_HDR], &request, FB).is_err());
        assert!(owner.accept(&reply[..FRAME_BYTES - 1], &request, FB).is_err());
        assert!(owner.accept(&[0; FRAME_BYTES], &request, FB).is_err());
        wr32(&mut reply, 16, 0x35);
        assert_eq!(owner.accept(&reply, &request, FB), Err(Error::Rm { what: CLASS, status: 0x35 }));
        assert!(owner.extent().is_none());
    }
}
