// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! R535 r535_chan_ramfc_write and r535_ce_obj_ctor with externally owned backing.
use crate::{rm, wr32, Clock, Error, Mmio};
use core::mem::ManuallyDrop;

pub const BIND: u32 = 0xa06f0104;
pub const SCHEDULE: u32 = 0xa06f0103;
pub const COPY_CLASS: u32 = 0xc7b5;
// R535 ctrla06fgpfifo.h, forwarded to GSP by kchannelCtrlCmdStopChannel.
const STOP_CHANNEL: u32 = 0xa06f0112;

#[derive(PartialEq)]
enum State {
    Allocated,
    Ready,
    Disabled,
    ObjectsClosed,
    Uncertain,
}

/// R535 object-close acknowledgements. The caller still owns all backing and
/// the external VAS remains attached.
#[derive(Debug, PartialEq, Eq)]
pub struct CloseReceipt {
    pub copy_object: rm::FreeReply,
    pub channel: rm::FreeReply,
}

/// Dropping this record deliberately retains its pins, including on errors.
pub struct CopyLifecycle<B> {
    pins: ManuallyDrop<B>,
    channel: u32,
    object: u32,
    engine: u32,
    state: State,
}

impl<B> CopyLifecycle<B> {
    /// # Safety
    /// The successful C56F allocation must match this plan in this live RM
    /// session. The supplied owner must hold every subordinate lease until
    /// recovery. Reserve a fresh child handle and verify C7B5 for this CE.
    /// Calls must remain serialized with scheduling, submission and teardown.
    /// Rejected inputs also return a retained owner: C56F already exists.
    pub unsafe fn from_allocated(
        plan: &crate::channel::CopyChannel,
        object: u32,
        pins: B,
    ) -> Result<Self, ManuallyDrop<B>> {
        let pins = ManuallyDrop::new(pins);
        if [
            0,
            rm::CLIENT,
            rm::DEVICE,
            rm::SUBDEVICE,
            plan.va_space,
            plan.handle(),
        ]
        .contains(&object)
            || plan.encode().is_err()
        {
            return Err(pins);
        }
        Ok(Self {
            pins,
            channel: plan.handle(),
            object,
            engine: plan.copy_engine_type,
            state: State::Allocated,
        })
    }

    /// Bind the channel, enable it on the runlist, allocate the CE child, and
    /// obtain an opaque work-submit token. The ring must remain empty.
    pub fn prepare(
        &mut self,
        s: &mut rm::Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
    ) -> Result<u32, Error> {
        if self.state != State::Allocated {
            return Err(Error::Gsp("channel preparation already attempted"));
        }
        self.state = State::Uncertain;
        self.control(s, m, c, BIND, &self.engine.to_le_bytes())?;
        self.control(s, m, c, SCHEDULE, &[1, 0])?;
        let mut params = [0; 8];
        wr32(&mut params, 0, 1);
        wr32(&mut params, 4, self.engine);
        let mut req = [0; rm::ALLOC_HDR + 8];
        rm::alloc_request(
            &mut req,
            rm::CLIENT,
            self.channel,
            self.object,
            COPY_CLASS,
            &params,
        );
        let r = s.call(m, c, rm::FN_GSP_RM_ALLOC, &req)?;
        if r.len() < rm::ALLOC_HDR || r[..16] != req[..16] {
            return Err(Error::Gsp("unexpected copy object allocation reply"));
        }
        let status = crate::rd32(r, 16).unwrap();
        if status != 0 {
            return Err(Error::Rm {
                what: COPY_CLASS,
                status,
            });
        }
        if r.len() != rm::ALLOC_HDR && (r.len() != req.len() || r[20..24] != req[20..24]) {
            return Err(Error::Gsp("invalid copy object allocation length"));
        }
        let token = s.channel_work_submit_token(m, c, rm::CLIENT, self.channel)?;
        self.state = State::Ready;
        Ok(token)
    }

    /// Request runlist removal. A successful control reply acknowledges the
    /// firmware request. DMA and mapping reclamation require independent proof.
    pub fn disable(
        &mut self,
        s: &mut rm::Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
    ) -> Result<(), Error> {
        if self.state != State::Ready {
            return Err(Error::Gsp("channel is not ready for disable"));
        }
        self.state = State::Uncertain;
        self.control(s, m, c, SCHEDULE, &[0, 0])?;
        self.state = State::Disabled;
        Ok(())
    }

    /// Wait for idle and request unbind and removal of a completed channel.
    pub(crate) fn stop_completed(
        &mut self,
        s: &mut rm::Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
    ) -> Result<(), Error> {
        if self.state != State::Ready {
            return Err(Error::Gsp("channel is not ready for stop"));
        }
        self.state = State::Uncertain;
        self.control(s, m, c, STOP_CHANNEL, &[0])?; // bImmediate = NV_FALSE
        if s.first_fault().is_some() {
            return Err(Error::Gsp("GSP fault during completed channel stop"));
        }
        self.state = State::Disabled;
        Ok(())
    }

    /// Close the CE child, then its C56F channel, after runlist removal.
    /// Acknowledgements leave backing pinned and do not prove DMA quiescence.
    ///
    /// # Safety
    /// Use the original exclusive session and GPU. The ring must have remained
    /// empty throughout the channel's lifetime, with no doorbell publication.
    pub unsafe fn close_empty(
        &mut self,
        s: &mut rm::Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
    ) -> Result<CloseReceipt, Error> {
        self.close_objects(s, m, c)
    }

    pub(crate) fn close_objects(
        &mut self,
        s: &mut rm::Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
    ) -> Result<CloseReceipt, Error> {
        if self.state != State::Disabled {
            return Err(Error::Gsp("channel is not ready for object close"));
        }
        self.state = State::Uncertain;
        let copy_object = s.free_receipt(m, c, rm::CLIENT, self.object)?;
        if s.first_fault().is_some() {
            return Err(Error::Gsp("GSP fault during copy object close"));
        }
        let channel = s.free_receipt(m, c, rm::CLIENT, self.channel)?;
        if s.first_fault().is_some() {
            return Err(Error::Gsp("GSP fault during copy channel close"));
        }
        self.state = State::ObjectsClosed;
        Ok(CloseReceipt { copy_object, channel })
    }

    fn control(
        &self,
        s: &mut rm::Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
        cmd: u32,
        p: &[u8],
    ) -> Result<(), Error> {
        let mut req = [0; rm::CONTROL_HDR + 4];
        let n = rm::CONTROL_HDR + p.len();
        rm::control_request(&mut req[..n], rm::CLIENT, self.channel, cmd, p);
        let r = s.call(m, c, rm::FN_GSP_RM_CONTROL, &req[..n])?;
        if r.len() < rm::CONTROL_HDR || r[..12] != req[..12] {
            return Err(Error::Gsp("unexpected channel control reply"));
        }
        let status = crate::rd32(r, 12).unwrap();
        if status != 0 {
            return Err(Error::Rm { what: cmd, status });
        }
        if r.len() != n || r[16..20] != req[16..20] || r[rm::CONTROL_HDR..] != *p {
            return Err(Error::Gsp("invalid channel control parameters"));
        }
        Ok(())
    }

    /// # Safety
    /// Independently verify the channel has stopped, all DMA completed and RM
    /// objects/mappings no longer reference these leases, or verify a device
    /// reset with equivalent guarantees. A disable reply alone is insufficient.
    pub unsafe fn after_verified_teardown(self) -> B {
        ManuallyDrop::into_inner(self.pins)
    }
}
