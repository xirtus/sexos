// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Device controls for a fresh, externally owned GA104 VAS with a pinned root.
//! NVIDIA 535.113.01 ctrl0080dma.h, nvGpuOpsUnsetPageDirectory and
//! gvaspaceExternalRootDirRevoke; Nouveau r535_mmu_vaspace_del.

use crate::rm::{self, Session, CLIENT, DEVICE};
use crate::{rd32, wr32, wr64, Clock, Error, Mmio};
use core::ops::Range;

const SET: u32 = 0x801813;
const UNSET: u32 = 0x801814;

#[derive(PartialEq)]
enum State {
    New,
    Allocated,
    Attached,
    Closed,
    Uncertain,
}

/// Firmware acknowledged UNSET and the FREE of the exact requested VAS.
/// External page tables and mappings remain owned by the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TeardownReceipt {
    pub vaspace: u32,
    pub free: rm::FreeReply,
}

/// The owner must preserve this object's identity across GSP sessions and
/// keep its backing pinned externally. Dropping this record issues no RM calls.
pub struct ExternalVas {
    coherent: bool,
    handle: u32,
    root: u64,
    state: State,
}

impl ExternalVas {
    /// Exposes a VAS handle only after RM acknowledged the external root.
    /// This is not evidence that any leaf mapping remains pinned or visible.
    pub fn attached_handle(&self) -> Option<u32> {
        (self.state == State::Attached).then_some(self.handle)
    }

    /// # Safety
    /// Reserve a fresh handle under this driver's CLIENT/DEVICE and a private,
    /// initialized, GPU-visible, physically contiguous local VRAM page. Retain
    /// both until verified cleanup or device reset, including transport errors.
    /// Serialize all operations against the same RM session and device lifetime.
    pub unsafe fn new(handle: u32, owned_vram_page: Range<u64>) -> Option<Self> {
        Self::checked(handle, owned_vram_page, false)
    }

    /// # Safety
    /// Same lifetime and handle obligations as `new`. The page must be a DMA
    /// lease coherent with this non-confidential, bare-metal GA104 PF, for
    /// subdevice instance zero with ATS disabled, and pinned in its IOMMU domain.
    /// Supply the device-visible IOVA. A CPU physical address is insufficient.
    pub unsafe fn coherent_sysmem(handle: u32, owned_dma_page: Range<u64>) -> Option<Self> {
        Self::checked(handle, owned_dma_page, true)
    }

    fn checked(handle: u32, page: Range<u64>, coherent: bool) -> Option<Self> {
        let root = page.start;
        if [0, CLIENT, DEVICE, rm::SUBDEVICE].contains(&handle)
            || root % 4096 != 0
            || page.end.checked_sub(root) != Some(4096)
            || (coherent && root == 0)
            || page.end > (1u64 << if coherent { 47 } else { 37 })
        {
            return None;
        }
        Some(Self {
            coherent,
            handle,
            root,
            state: State::New,
        })
    }

    pub fn allocate(
        &mut self,
        s: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
    ) -> Result<(), Error> {
        if self.state != State::New {
            return Err(Error::Gsp("external VAS already attempted"));
        }
        let mut params = [0; 48];
        wr32(&mut params, 4, 1 << 3);
        let mut req = [0; rm::ALLOC_HDR + 48];
        rm::alloc_request(
            &mut req,
            CLIENT,
            DEVICE,
            self.handle,
            rm::FERMI_VASPACE_A,
            &params,
        );
        self.state = State::Uncertain;
        let r = s.call(m, c, rm::FN_GSP_RM_ALLOC, &req)?;
        if r.len() < rm::ALLOC_HDR || r[..16] != req[..16] {
            return Err(Error::Gsp("unexpected external VAS allocation reply"));
        }
        let status = rd32(r, 16).unwrap();
        if status != 0 {
            return Err(Error::Rm {
                what: rm::FERMI_VASPACE_A,
                status,
            });
        }
        // RM_ALLOC callers need no output. Accept a fixed header or the
        // complete in/out allocation struct (vaSize and vaBase can change).
        if r.len() != rm::ALLOC_HDR && (r.len() != req.len() || rd32(r, 20) != Some(48)) {
            return Err(Error::Gsp("invalid external VAS allocation length"));
        }
        self.state = State::Allocated;
        Ok(())
    }

    /// # Safety
    /// All channels using this VAS must be idle and unscheduled throughout.
    /// The four 8-byte root entries and their backing hierarchy must be visible.
    pub unsafe fn attach(
        &mut self,
        s: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
    ) -> Result<(), Error> {
        if self.state != State::Allocated {
            return Err(Error::Gsp("external VAS not ready for SET"));
        }
        let mut params = [0; 32];
        wr64(&mut params, 0, self.root);
        wr32(&mut params, 8, 4);
        wr32(&mut params, 16, self.handle);
        if self.coherent {
            // nvGpuOpsSetPageDirectory: SYSMEM_COH | ALL_CHANNELS, unicast.
            wr32(&mut params, 12, 1 | (1 << 3));
            wr32(&mut params, 24, 1);
            wr32(&mut params, 28, u32::MAX); // invalid PASID, no ATS
        }
        self.update(s, m, c, SET, &params)?;
        self.state = State::Attached;
        Ok(())
    }

    /// # Safety
    /// All channels must be independently verified idle and unscheduled before
    /// and during UNSET. Success alone does not establish DMA quiescence.
    pub unsafe fn detach(
        &mut self,
        s: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
    ) -> Result<(), Error> {
        if self.state != State::Attached {
            return Err(Error::Gsp("external VAS not attached"));
        }
        let mut params = [0; 8];
        wr32(&mut params, 0, self.handle);
        if self.coherent {
            wr32(&mut params, 4, 1);
        }
        self.update(s, m, c, UNSET, &params)?;
        self.state = State::Allocated;
        Ok(())
    }

    /// Restore the VAS's RM page-directory state, then close the VAS object.
    /// A failure leaves ownership uncertain. Neither reply establishes DMA
    /// quiescence or transfers ownership of the root and its backing.
    ///
    /// # Safety
    /// Use the original GPU and session. Independently establish that all GPU
    /// references to this VAS have retired and its GPU/PCI DMA has drained.
    /// Prevent new use and retain the root, tables, mappings, and handle until
    /// teardown is independently verified or a reset provides equivalent proof.
    pub unsafe fn request_teardown(
        &mut self,
        s: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
    ) -> Result<TeardownReceipt, Error> {
        unsafe { self.detach(s, m, c) }?;
        self.state = State::Uncertain;
        let free = s.free_receipt(m, c, CLIENT, self.handle)?;
        match free {
            rm::FreeReply::Object { client: CLIENT, object } if object == self.handle => {
                self.state = State::Closed;
                Ok(TeardownReceipt { vaspace: self.handle, free })
            }
            _ => Err(Error::Gsp("VAS FREE missing correlated object receipt")),
        }
    }

    fn update(
        &mut self,
        s: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
        cmd: u32,
        params: &[u8],
    ) -> Result<(), Error> {
        let mut req = [0; rm::CONTROL_HDR + 32];
        let n = rm::CONTROL_HDR + params.len();
        rm::control_request(&mut req[..n], CLIENT, DEVICE, cmd, params);
        self.state = State::Uncertain;
        let r = s.call(m, c, rm::FN_GSP_RM_CONTROL, &req[..n])?;
        if r.len() < rm::CONTROL_HDR || r[..12] != req[..12] {
            return Err(Error::Gsp("unexpected page directory control reply"));
        }
        let status = rd32(r, 12).unwrap();
        if status != 0 {
            return Err(Error::Rm { what: cmd, status });
        }
        if r.len() != n
            || rd32(r, 16) != Some(params.len() as u32)
            || r[rm::CONTROL_HDR..] != *params
        {
            return Err(Error::Gsp("invalid page directory control parameters"));
        }
        Ok(())
    }
}
