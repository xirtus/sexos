// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Talking to GSP-RM once it runs (stage N4c): one RPC at a time over the queues the
//! boot set up, the static configuration GSP-RM gathered while starting, and RM
//! objects (client, device, subdevice) and controls on them.
//!
//! Display (N5) and acceleration (N6) are RM objects too; this is the layer they use.
//! Layouts are NVIDIA's 535.113.01 structures as nouveau's `nvrm` excerpts give them
//! (`rpc_gsp_rm_alloc_v03_00`, `rpc_gsp_rm_control_v03_00`, `rpc_free_v03_00`,
//! `GspStaticConfigInfo`); `tests/structs.rs` pins the offsets checked against them with a
//! C compiler.

use crate::boot::Memory;
use crate::falcon::GSP;
use crate::msgq::{self, Queues};
use crate::{regs, rd32, rd64, rpc, sequencer, wr32, Clock, Error, Mmio};

pub const FN_FREE: u32 = 10;
pub const FN_GET_GSP_STATIC_INFO: u32 = 65;
pub const FN_GSP_RM_CONTROL: u32 = 76;
pub const FN_GSP_RM_ALLOC: u32 = 103;

/// RM classes.
pub const NV01_ROOT: u32 = 0x0;
pub const NV01_DEVICE_0: u32 = 0x80;
pub const NV20_SUBDEVICE_0: u32 = 0x2080;
pub const FERMI_VASPACE_A: u32 = 0x90f1;

/// Handles, as nouveau picks them (`nvkm/subdev/gsp/rm/handles.h`).
pub const CLIENT: u32 = 0xc1d0_0001;
pub const DEVICE: u32 = 0xde1d_0000;
pub const SUBDEVICE: u32 = 0x5d1d_0000;

pub const ALLOC_HDR: usize = 32;
pub const CONTROL_HDR: usize = 24;
pub const STATIC_INFO_SIZE: usize = 2168;

/// `NV2080_CTRL_CMD_INTERNAL_DISPLAY_GET_STATIC_INFO`, on GSP-RM's internal subdevice.
pub const CTRL_INTERNAL_DISPLAY_GET_STATIC_INFO: u32 = 0x2080_0a01;
pub const DISPLAY_STATIC_INFO_SIZE: usize = 28;

/// `NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2` on the application's RM device.
pub const CTRL_GPU_GET_CLASSLIST_V2: u32 = 0x0080_0292;
/// R535 FIFO topology and CE fault method buffer size on the internal subdevice.
const CTRL_FIFO_GET_DEVICE_INFO_TABLE: u32 = 0x2080_1112;
const CTRL_CE_GET_FAULT_METHOD_BUFFER_SIZE: u32 = 0x2080_2a08;
pub const MAX_DEVICE_CLASSES: usize = 160;
const CLASS_LIST_PARAMS: usize = 4 + MAX_DEVICE_CLASSES * 4;

/// NVIDIA 535.113.01 ctrlc36f.h: one opaque NvU32 on an already-allocated channel.
pub const CTRL_GPFIFO_GET_WORK_SUBMIT_TOKEN: u32 = 0xc36f_0108;
/// R535 `ctrla06fgpfifo.h`: channel BIND and runlist SCHEDULE controls.
pub const CTRL_GPFIFO_BIND: u32 = 0xa06f_0104;
pub const CTRL_GPFIFO_SCHEDULE: u32 = 0xa06f_0103;
const GR_SCHEDULE_ENABLE: [u8; 2] = [1, 0]; // bEnable, bSkipSubmit

const WORK_SUBMIT_TOKEN_BODY_BYTES: usize = CONTROL_HDR + 4;

/// One bounded RM_CONTROL body exchange. The transport handles its outer
/// envelope separately and may return an error without exposing a body.
pub struct WorkSubmitTokenTrace {
    request: [u8; WORK_SUBMIT_TOKEN_BODY_BYTES],
    reply: [u8; WORK_SUBMIT_TOKEN_BODY_BYTES],
    reply_len: Option<usize>,
}

impl WorkSubmitTokenTrace {
    pub fn new(client: u32, channel: u32) -> Self {
        Self {
            request: work_submit_token_request(client, channel),
            reply: [0; WORK_SUBMIT_TOKEN_BODY_BYTES],
            reply_len: None,
        }
    }

    pub fn request(&self) -> &[u8; WORK_SUBMIT_TOKEN_BODY_BYTES] { &self.request }
    pub fn reply_len(&self) -> Option<usize> { self.reply_len }

    pub fn reply(&self) -> Option<&[u8]> {
        self.reply_len.filter(|&len| len <= self.reply.len()).map(|len| &self.reply[..len])
    }

    fn observe_reply(&mut self, reply: &[u8]) {
        self.reply_len = Some(reply.len());
        if reply.len() <= self.reply.len() {
            self.reply[..reply.len()].copy_from_slice(reply);
        }
    }
}

/// Messages are awaited this many times 10 us (nouveau allows seconds per RPC).
pub const DEFAULT_POLLS: u32 = 200_000;

/// Bounded, read-only snapshot of an R535 C56F allocation reply. Offsets in
/// `changed` are relative to `NV_CHANNEL_ALLOC_PARAMS`, not the RPC header.
/// A successful status does not imply that the returned parameters echo the
/// request; this record lets hardware runs establish the actual reply shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrAllocWordChange {
    pub offset: u16,
    pub requested: u32,
    pub returned: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrAllocTelemetry {
    pub reply_len: usize,
    pub expected_len: usize,
    /// Complete request frame and the bounded reply prefix, captured before
    /// status or backing validation. `reply_len` records the wire length even
    /// when it exceeds this fixed-size buffer.
    pub request: [u8; ALLOC_HDR + crate::channel::PARAM_BYTES],
    pub reply: [u8; ALLOC_HDR + crate::channel::PARAM_BYTES],
    pub reply_captured: usize,
    pub reply_status: Option<u32>,
    pub reply_param_bytes: Option<u32>,
    pub changed_words: u16,
    pub captured_changes: u8,
    pub changed: [Option<GrAllocWordChange>; 12],
}

impl GrAllocTelemetry {
    fn capture(request: &[u8], reply: &[u8]) -> Self {
        let mut record = Self {
            reply_len: reply.len(), expected_len: request.len(),
            request: [0; ALLOC_HDR + crate::channel::PARAM_BYTES],
            reply: [0; ALLOC_HDR + crate::channel::PARAM_BYTES],
            reply_captured: reply.len().min(ALLOC_HDR + crate::channel::PARAM_BYTES),
            reply_status: rd32(reply, 16), reply_param_bytes: rd32(reply, 20),
            changed_words: 0, captured_changes: 0, changed: [None; 12],
        };
        record.request[..request.len()].copy_from_slice(request);
        record.reply[..record.reply_captured].copy_from_slice(&reply[..record.reply_captured]);
        // Only complete returned words are comparable. A short reply is
        // reported by reply_len, not misrepresented as changed zero words.
        let available = reply.len().saturating_sub(ALLOC_HDR)
            .min(request.len().saturating_sub(ALLOC_HDR)) / 4;
        for index in 0..available {
            let offset = ALLOC_HDR + index * 4;
            let expected = rd32(request, offset).unwrap();
            let returned = rd32(reply, offset).unwrap();
            if expected != returned {
                record.changed_words += 1;
                let captured = usize::from(record.captured_changes);
                if captured < record.changed.len() {
                    record.changed[captured] = Some(GrAllocWordChange {
                        offset: (index * 4) as u16, requested: expected, returned,
                    });
                    record.captured_changes += 1;
                }
            }
        }
        record
    }
}

/// R535 channel allocation returns two RM-owned outputs in the full 360-byte
/// `NV_CHANNEL_ALLOC_PARAMS`: `cid` at 0x84 and the transient internal
/// `hPhysChannelGroup` at 0xf0. OpenRM increments `cid` and may allocate a
/// KEPLER_CHANNEL_GROUP_A while constructing the channel. Neither output is a
/// license to change the supplied VAS, USERD, instance or method backing.
/// The returned group handle must not be used as a caller-owned RM handle.
fn gr_alloc_backing_reply_matches(request: &[u8], reply: &[u8]) -> bool {
    const BYTES: usize = crate::channel::PARAM_BYTES;
    if request.len() != ALLOC_HDR + BYTES || reply.len() != request.len()
        || rd32(reply, 20) != Some(BYTES as u32) {
        return false;
    }
    (0..BYTES).step_by(4).all(|offset| {
        offset == 0x84 || offset == 0xf0
            || reply[ALLOC_HDR + offset..ALLOC_HDR + offset + 4]
                == request[ALLOC_HDR + offset..ALLOC_HDR + offset + 4]
    })
}

/// R535 ALLOC may return only a header or the complete in/out parameters.
/// Neither form can admit an unrelated VAS object under a successful status.
fn acknowledge_va_space_alloc(request: &[u8; ALLOC_HDR + 48], reply: &[u8])
    -> Result<(), Error> {
    if reply.len() < ALLOC_HDR || reply[..16] != request[..16] {
        return Err(Error::Gsp("uncorrelated VA space allocation reply"));
    }
    match rd32(reply, 16) {
        Some(0) => {},
        Some(status) => return Err(Error::Rm { what: FERMI_VASPACE_A, status }),
        None => return Err(Error::Gsp("missing VA space allocation status")),
    }
    let bytes = rd32(reply, 20).ok_or(Error::Gsp("missing VA space parameter size"))?;
    if !(reply.len() == ALLOC_HDR && (bytes == 0 || bytes == 48)
        || reply.len() == request.len() && bytes == 48) {
        return Err(Error::Gsp("invalid VA space allocation reply length"));
    }
    Ok(())
}

/// First fault notice consumed while this session waited for replies. Its
/// absence gives no ordering guarantee against a pending or future GPU event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultNotice {
    /// R535 rpc_rc_triggered_v17_02. chid is the raw firmware field.
    Recovery { engine: u32, chid: u32, exception: u32, scope: u32, partition: u16 },
    /// R535's empty MMU notice directs the host to service the fault buffer.
    MmuFaultQueued,
    Malformed { event: u32, bytes: usize, result: u32 },
}

impl FaultNotice {
    fn decode(event: u32, result: u32, body: &[u8]) -> Option<Self> {
        match event {
            rpc::EV_RC_TRIGGERED if result == 0 && body.len() == 20 => Some(Self::Recovery {
                engine: rd32(body, 0)?, chid: rd32(body, 4)?, exception: rd32(body, 8)?,
                scope: rd32(body, 12)?, partition: crate::rd16(body, 16)?,
            }),
            rpc::EV_MMU_FAULT_QUEUED if result == 0 && body.is_empty() => Some(Self::MmuFaultQueued),
            rpc::EV_RC_TRIGGERED | rpc::EV_MMU_FAULT_QUEUED =>
                Some(Self::Malformed { event, bytes: body.len(), result }),
            _ => None,
        }
    }
}

/// First `rpc_os_error_log_v17_00` of this Session (open-gpu-kernel-modules
/// 535.113.01 g_rpc-structures.h: NvU32 exceptType, runlistId, chid, then
/// char errString[0x100]). `text` keeps the start of errString.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ErrorLog { pub exception: u32, pub runlist: u32, pub chid: u32, pub text: [u8; 120], pub text_len: u8 }

impl ErrorLog {
    fn decode(event: u32, body: &[u8]) -> Option<Self> {
        if event != rpc::EV_OS_ERROR_LOG || body.len() < 12 { return None; }
        let tail = &body[12..];
        let len = tail.iter().position(|&b| b == 0).unwrap_or(tail.len()).min(120);
        let mut text = [0; 120];
        text[..len].copy_from_slice(&tail[..len]);
        Some(Self { exception: rd32(body, 0)?, runlist: rd32(body, 4)?, chid: rd32(body, 8)?, text, text_len: len as u8 })
    }

    /// The printable start of errString; non-ASCII bytes end it.
    pub fn text(&self) -> &str {
        let bytes = &self.text[..self.text_len as usize];
        let end = bytes.iter().position(|b| !(0x20..0x7f).contains(b)).unwrap_or(bytes.len());
        core::str::from_utf8(&bytes[..end]).unwrap_or("")
    }
}

impl core::fmt::Debug for ErrorLog {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "ErrorLog {{ exception: {}, runlist: {}, chid: {}, text: {:?} }}",
            self.exception, self.runlist, self.chid, self.text())
    }
}

/// The driver's half of the RPC channel after `GSP_INIT_DONE`.
pub struct Session<'m, 'a> {
    mem: &'m mut Memory<'a>,
    q: Queues,
    resume: sequencer::Resume,
    saved: [u32; 8],
    // Replies are matched by function. Keep this set after an uncertain exit:
    // a later request of the same function could otherwise accept the old reply.
    awaiting_reply: bool,
    pub polls: u32,
    /// Messages that were not the awaited reply (logs, notices, sequencer runs).
    pub other_events: u32,
    first_fault: Option<FaultNotice>,
    first_error_log: Option<ErrorLog>,
}

impl<'m, 'a> Session<'m, 'a> {
    /// Read the four queue indices and the INIT/INTR/RM log producer words.
    /// This accesses coherent memory only and never consumes a queue entry.
    pub fn producer_sample(&self) -> (Result<[u32; 4], Error>, [Option<u64>; 3]) {
        use crate::libos::log_put;
        (self.q.indices(self.mem.shm.cpu), [
            log_put(&self.mem.loginit), log_put(&self.mem.logintr), log_put(&self.mem.logrm),
        ])
    }

    /// `cmdq_seq` and `app_version` come from the boot's [`crate::boot::Report`].
    /// Construct once for freshly booted queues. Recreating a session over queues
    /// with an outstanding reply cannot reestablish request/reply synchronization.
    pub fn new(mem: &'m mut Memory<'a>, cmdq_seq: u32, app_version: u32) -> Self {
        let resume = sequencer::Resume { libos_bus: mem.libos.bus, app_version };
        let mut q = Queues::new(msgq::shared_layout());
        q.seq = cmdq_seq;
        Session { mem, q, resume, saved: [0; 8], awaiting_reply: false, polls: DEFAULT_POLLS, other_events: 0, first_fault: None, first_error_log: None }
    }

    /// This sticky record spans this Session only. No drain or health check is
    /// implied; the production owner must preserve observations across calls.
    pub fn first_fault(&self) -> Option<FaultNotice> { self.first_fault }

    /// First firmware error-log event (Xid number and text) seen by this Session.
    pub fn first_error_log(&self) -> Option<ErrorLog> { self.first_error_log }

    /// Service a bounded number of unsolicited GSP messages between RPCs.
    /// Reaching `limit` makes no claim about the rest of the queue. A timeout
    /// or protocol error leaves the transport unusable until verified reset.
    pub fn poll_events(&mut self, m: &mut impl Mmio, c: &mut impl Clock, limit: u32) -> Result<u32, Error> {
        if self.awaiting_reply { return Err(Error::Gsp("previous RPC reply remains outstanding")); }
        let half = self.mem.scratch.len() / 2;
        for index in 0..limit {
            let received = self.q.recv(self.mem.shm.cpu, &mut self.mem.scratch[half..]);
            let message = match received {
                Ok(None) => return Ok(index),
                Ok(Some(message)) => message,
                Err(error) => {
                    self.awaiting_reply = true;
                    return Err(error);
                }
            };
            if message.function < rpc::FIRST_EVENT {
                self.awaiting_reply = true;
                return Err(Error::Gsp("unsolicited RM reply"));
            }
            if let Err(error) = self.observe_event(m, c, message, half) {
                self.awaiting_reply = true;
                return Err(error);
            }
        }
        Ok(limit)
    }

    fn observe_event(&mut self, m: &mut impl Mmio, c: &mut impl Clock, message: msgq::Rpc,
                     half: usize) -> Result<(), Error> {
        let payload = &self.mem.scratch[half..half + message.len];
        self.other_events = self.other_events.saturating_add(1);
        if self.first_fault.is_none() {
            self.first_fault = FaultNotice::decode(message.function, message.result, payload);
        }
        if self.first_error_log.is_none() {
            self.first_error_log = ErrorLog::decode(message.function, payload);
        }
        if message.function == rpc::EV_GSP_RUN_CPU_SEQUENCER {
            sequencer::run(m, c, payload, &self.resume, &mut self.saved)?;
        }
        Ok(())
    }

    /// Send `function` with `payload` and wait for GSP-RM's answer to it; returns the
    /// answer's payload. Sequencer scripts are run meanwhile, other messages skipped.
    pub fn call(&mut self, m: &mut impl Mmio, c: &mut impl Clock, function: u32, payload: &[u8]) -> Result<&[u8], Error> {
        if self.awaiting_reply { return Err(Error::Gsp("previous RPC reply remains outstanding")); }
        c.checkpoint()?;
        let half = self.mem.scratch.len() / 2;
        {
            let (tx, _) = self.mem.scratch.split_at_mut(half);
            self.q.push(self.mem.shm.cpu, tx, function, payload)?;
        }
        self.awaiting_reply = true;
        GSP.wr(m, regs::falcon::QUEUE_HEAD0, 0);
        for _ in 0..self.polls.max(1) {
            let rx = &mut self.mem.scratch[half..];
            match self.q.recv(self.mem.shm.cpu, rx)? {
                Some(msg) if msg.function == function => {
                    c.checkpoint()?;
                    self.awaiting_reply = false;
                    if msg.result != 0 { return Err(Error::Rpc { function, status: msg.result }); }
                    return Ok(&self.mem.scratch[half..half + msg.len]);
                }
                Some(msg) => {
                    c.checkpoint()?;
                    self.observe_event(m, c, msg, half)?;
                }
                None => c.delay_us(10),
            }
        }
        Err(Error::Gsp("timed out waiting for an RPC reply"))
    }

    /// End this command session after its owner has drained clients and GPU work.
    /// Success observes a successful DRIVER_EXIT reply followed by the exact
    /// R535 LibOS processor-suspended mailbox value. All mappings and DMA storage
    /// must remain owned through the subsequent firmware and WPR teardown.
    pub fn driver_exit(mut self, m: &mut impl Mmio, c: &mut impl Clock) -> Result<(), Error> {
        self.request_driver_exit(m, c)
    }

    /// Finish native driver exit on the GA10x boot path after the owner drains work.
    /// Supply the same GPU's VBIOS and authenticated unload firmware used by boot.
    /// Caller retains every mapping and allocation on success and on error.
    pub fn driver_exit_and_unload(mut self, m: &mut impl Mmio, c: &mut impl Clock,
                                  vbios: &crate::vbios::Vbios, unload: &[u8]) -> Result<(), Error> {
        self.request_driver_exit(m, c)?;
        // The processor is suspended. Do not overwrite shared queues that
        // still contain an unexamined event or reply from this generation.
        if self.q.pending(self.mem.shm.cpu) {
            return Err(Error::Gsp("pending message after driver exit"));
        }
        crate::boot::finish_driver_exit(m, c, self.mem, vbios, unload)
    }

    /// Close the sole, idle client created by open_device, then perform native
    /// exit. The caller must already have stopped submissions, observed all work
    /// complete and retired any additional RM objects. An error can leave a
    /// partially closed tree: retain the pool and do not start another boot.
    pub fn close_device_and_unload(mut self, m: &mut impl Mmio, c: &mut impl Clock,
                                   vbios: &crate::vbios::Vbios, unload: &[u8]) -> Result<(), Error> {
        for object in [SUBDEVICE, DEVICE, CLIENT] {
            if self.first_fault().is_some() { return Err(Error::Gsp("fault before driver close")); }
            match self.free_receipt(m, c, CLIENT, object)? {
                FreeReply::Object { client, object: got } if (client, got) == (CLIENT, object) => {}
                FreeReply::Object { .. } => return Err(Error::Gsp("unexpected RM_FREE object on driver close")),
                FreeReply::HeaderOnly => return Err(Error::Gsp("uncertain header-only RM_FREE on driver close")),
            }
        }
        self.driver_exit_and_unload(m, c, vbios, unload)
    }

    fn request_driver_exit(&mut self, m: &mut impl Mmio, c: &mut impl Clock) -> Result<(), Error> {
        if self.first_fault().is_some() { return Err(Error::Gsp("fault before driver exit")); }
        const PROCESSOR_SUSPENDED: u32 = 0x8000_0000;
        match GSP.rd(m, regs::falcon::MAILBOX0) {
            PROCESSOR_SUSPENDED => return Err(Error::Gsp("processor already reported suspended")),
            u32::MAX => return Err(Error::Gsp("GSP mailbox unavailable before driver exit")),
            _ => {}
        }
        self.call(m, c, rpc::FN_UNLOADING_GUEST_DRIVER, &rpc::GuestDriverUnload::DriverExit.payload())?;
        if self.first_fault().is_some() { return Err(Error::Gsp("fault during driver exit")); }
        // NVIDIA 535.113.01 _kgspIsProcessorSuspended compares the entire word.
        crate::wait_for(m, c, GSP.base + regs::falcon::MAILBOX0, u32::MAX,
                        PROCESSOR_SUSPENDED, self.polls, 10)?;
        Ok(())
    }

    /// What GSP-RM found while starting: the GPU's name, memory, units, handles.
    pub fn static_info(&mut self, m: &mut impl Mmio, c: &mut impl Clock) -> Result<StaticInfo, Error> {
        let req = [0u8; STATIC_INFO_SIZE];
        let r = self.call(m, c, FN_GET_GSP_STATIC_INFO, &req)?;
        StaticInfo::parse(r)
    }

    /// Allocate an RM object; `params` is the class's allocation structure.
    pub fn alloc(&mut self, m: &mut impl Mmio, c: &mut impl Clock, client: u32, parent: u32, object: u32, class: u32, params: &[u8]) -> Result<(), Error> {
        let mut req = [0u8; ALLOC_HDR + 128];
        let n = ALLOC_HDR + params.len();
        if n > req.len() { return Err(Error::BufferTooSmall { need: n, have: req.len() }); }
        alloc_request(&mut req[..n], client, parent, object, class, params);
        let r = self.call(m, c, FN_GSP_RM_ALLOC, &req[..n])?;
        match rd32(r, 16) {
            Some(0) => Ok(()),
            Some(status) => Err(Error::Rm { what: class, status }),
            None => Err(Error::Gsp("RM_ALLOC reply too short")),
        }
    }

    /// Allocate C56F under the driver's device. Ownership is external.
    ///
    /// # Safety
    /// The caller must own the live VAS, exclusively reserve the channel ID,
    /// obtain runqueue, CE type and method size from the device, and retain
    /// initialized mapped ring, instance, USERD and coherent method backing
    /// through an uncertain reply and until verified channel teardown/reset.
    pub unsafe fn alloc_copy_channel(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                                     channel: &crate::channel::CopyChannel) -> Result<(), Error> {
        use crate::channel::{CLASS, PARAM_BYTES};
        let mut req = [0; ALLOC_HDR + PARAM_BYTES];
        alloc_request(&mut req, CLIENT, DEVICE, channel.handle(), CLASS, &channel.encode()?);
        let r = self.call(m, c, FN_GSP_RM_ALLOC, &req)?;
        if r.len() < ALLOC_HDR || rd32(r, 0) != Some(CLIENT) || rd32(r, 4) != Some(DEVICE)
            || rd32(r, 8) != Some(channel.handle()) || rd32(r, 12) != Some(CLASS) {
            return Err(Error::Gsp("unexpected copy channel allocation reply"));
        }
        match rd32(r, 16) {
            Some(0) => {
                // R535 callers allow zero out-parameter bytes. If firmware
                // returns descriptors, reject any changed GPU backing before bind.
                if channel.aperture == crate::pte::Aperture::CoherentSystem && r.len() != ALLOC_HDR {
                    if r.len() != req.len() || rd32(r, 20) != Some(PARAM_BYTES as u32)
                        || r[ALLOC_HDR + 8..ALLOC_HDR + 32] != req[ALLOC_HDR + 8..ALLOC_HDR + 32]
                        || rd32(r, ALLOC_HDR + 128) != Some(channel.copy_engine_type)
                        || r[ALLOC_HDR + 144..ALLOC_HDR + 240] != req[ALLOC_HDR + 144..ALLOC_HDR + 240]
                    {
                        return Err(Error::Gsp("unexpected coherent channel backing reply"));
                    }
                }
                Ok(())
            },
            Some(status) => Err(Error::Rm { what: CLASS, status }),
            None => Err(Error::Gsp("missing copy channel allocation status")),
        }
    }

    /// Allocate a GR C56F after its page-table and channel backing were staged.
    /// This does not bind, schedule, promote a GR context, or submit work.
    ///
    /// # Safety
    /// The caller must own the attached VAS, exclusive channel ID, initialized
    /// ring/instance/USERD/method backing, and all GPU mappings. Preserve every
    /// lease through an uncertain reply and until verified teardown/reset.
    pub unsafe fn alloc_gr_channel(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                                   handle: u32, engine: u32,
                                   params: &[u8; crate::channel::PARAM_BYTES]) -> Result<(), Error> {
        let mut telemetry = None;
        // SAFETY: the caller retains exactly the same DMA and VAS leases.
        unsafe { self.alloc_gr_channel_observed(m, c, handle, engine, params, &mut telemetry) }
    }

    /// As `alloc_gr_channel`, also captures a bounded copy of the reply before
    /// any validation error. It issues no additional RPC or MMIO access.
    ///
    /// # Safety
    /// The caller must satisfy `alloc_gr_channel`'s ownership contract.
    pub unsafe fn alloc_gr_channel_observed(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                                   handle: u32, engine: u32,
                                   params: &[u8; crate::channel::PARAM_BYTES],
                                   telemetry: &mut Option<GrAllocTelemetry>) -> Result<(), Error> {
        // Preserve the boot-client diagnostic while the fresh-VMM path is
        // staged separately. Both paths share the same wire validation.
        unsafe { self.alloc_gr_channel_for(m, c, CLIENT, DEVICE, handle, engine,
            params, telemetry) }
    }

    /// Allocate a GR C56F below the supplied, retained RM client/device.
    /// This is the fresh-VMM variant of `alloc_gr_channel_observed`; it does
    /// not bind, schedule, promote or publish any GPU work.
    ///
    /// # Safety
    /// `client` and `device` are a correlated, live RM tree in this session;
    /// the caller owns the attached VAS named by `params`, the exclusive
    /// channel ID and initialized backing. Retain all leases after any
    /// uncertain reply until channel teardown or GPU reset is verified.
    pub unsafe fn alloc_gr_channel_for(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                                   client: u32, device: u32, handle: u32, engine: u32,
                                   params: &[u8; crate::channel::PARAM_BYTES],
                                   telemetry: &mut Option<GrAllocTelemetry>) -> Result<(), Error> {
        *telemetry = None;
        use crate::channel::{CLASS, PARAM_BYTES};
        let flags = rd32(params, 20).ok_or(Error::Gsp("missing GR channel flags"))?;
        let channel_id = (((flags >> 12) & 0x1ff) << 3) | ((flags >> 8) & 7);
        if client == 0 || device == 0 || client == device || handle == client
            || handle == device || !(1..=8).contains(&engine)
            || rd32(params, 128) != Some(engine)
            || handle != (0xf1f00000 | channel_id)
        {
            return Err(Error::Gsp("invalid GR channel allocation identity"));
        }
        let mut req = [0; ALLOC_HDR + PARAM_BYTES];
        alloc_request(&mut req, client, device, handle, CLASS, params);
        let r = self.call(m, c, FN_GSP_RM_ALLOC, &req)?;
        *telemetry = Some(GrAllocTelemetry::capture(&req, r));
        if r.len() < ALLOC_HDR || rd32(r, 0) != Some(client) || rd32(r, 4) != Some(device)
            || rd32(r, 8) != Some(handle) || rd32(r, 12) != Some(CLASS) {
            return Err(Error::Gsp("unexpected GR channel allocation reply"));
        }
        match rd32(r, 16) {
            Some(0) if gr_alloc_backing_reply_matches(&req, r) => Ok(()),
            Some(0) => Err(Error::Gsp("unexpected GR channel backing reply")),
            Some(status) => Err(Error::Rm { what: CLASS, status }),
            None => Err(Error::Gsp("missing GR channel allocation status")),
        }
    }

    /// R535 ordinary GR channel BIND. Nouveau performs this after C56F ALLOC
    /// and before SCHEDULE or context promotion. No GPFIFO is published.
    ///
    /// # Safety
    /// `channel` is a successfully allocated, exclusively owned C56F on
    /// `engine`; its VAS, USERD and all DMA backing remain pinned through any
    /// uncertain reply and until independently verified retirement/reset.
    pub unsafe fn bind_gr_channel(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
        channel: u32, engine: u32) -> Result<GrBindReceipt, Error> {
        unsafe { self.bind_gr_channel_for(m, c, CLIENT, channel, engine) }
    }

    /// Bind a C56F under its allocating RM client.
    ///
    /// # Safety
    /// The safety requirements of `bind_gr_channel` apply to the retained
    /// live C56F and backing under `client` in this session.
    pub unsafe fn bind_gr_channel_for(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
        client: u32, channel: u32, engine: u32) -> Result<GrBindReceipt, Error> {
        if !(1..=8).contains(&engine) || client == 0 || channel == 0
            || [client, DEVICE, SUBDEVICE].contains(&channel) {
            return Err(Error::Gsp("invalid GR bind identity"));
        }
        let params = engine.to_le_bytes();
        let mut frame = [0u8; CONTROL_HDR + 4];
        control_request(&mut frame, client, channel, CTRL_GPFIFO_BIND, &params);
        let reply = self.call(m, c, FN_GSP_RM_CONTROL, &frame)?;
        bind_ack(reply, client, channel, params)?;
        Ok(GrBindReceipt { client, channel, engine })
    }

    /// R535 ordinary GR channel SCHEDULE with `bEnable=1` and the default
    /// `bSkipSubmit=0`, as in Nouveau. This does not submit any user GPFIFO.
    ///
    /// # Safety
    /// The channel and its backing are still owned and pinned in the same RM
    /// generation as `bound`. On any error, do not reuse backing without a
    /// verified channel retirement or GPU reset.
    pub unsafe fn schedule_gr_channel(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
        bound: GrBindReceipt) -> Result<GrScheduleReceipt, Error> {
        let frame = gr_schedule_request(bound);
        let reply = self.call(m, c, FN_GSP_RM_CONTROL, &frame)?;
        gr_schedule_ack(reply, bound)?;
        Ok(GrScheduleReceipt { client: bound.client, channel: bound.channel, engine: bound.engine })
    }

    /// Allocate C7C0 on a scheduled, promoted ordinary GR channel. A class
    /// object is not evidence of QMD execution; no command is submitted here.
    ///
    /// # Safety
    /// `scheduled` and `promoted` refer to the same live RM generation and
    /// all context, command, USERD and VAS backing remain pinned. Preserve
    /// every lease after any ambiguous allocation reply.
    pub unsafe fn alloc_compute_object(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
        scheduled: GrScheduleReceipt,
        promoted: crate::gr_golden::PromotedGrChannel,
        object: u32) -> Result<ComputeObjectReceipt, Error> {
        if !scheduled.matches_promoted(promoted) || !scheduled.valid_object_handle(object) {
            return Err(Error::Gsp("compute object lacks scheduled promoted GR channel"));
        }
        let frame = compute_object_request(scheduled, object);
        let reply = self.call(m, c, FN_GSP_RM_ALLOC, &frame)?;
        compute_object_ack(&frame, reply)?;
        Ok(ComputeObjectReceipt { client: scheduled.client, channel: scheduled.channel, object })
    }

    /// Run an RM control on `object`; returns the control's parameters as GSP-RM
    /// filled them in.
    pub fn control(&mut self, m: &mut impl Mmio, c: &mut impl Clock, client: u32, object: u32, cmd: u32, params: &[u8]) -> Result<&[u8], Error> {
        let mut req = [0u8; CONTROL_HDR + 512];
        let n = CONTROL_HDR + params.len();
        if n > req.len() { return Err(Error::BufferTooSmall { need: n, have: req.len() }); }
        req[CONTROL_HDR..n].copy_from_slice(params);
        self.control_frame(m, c, client, object, cmd, &mut req[..n])
    }

    /// Inventory the dedicated R535 NV40_I2C object's physical ports. This
    /// stage performs no transaction and writes no DDC or SCDC register.
    pub fn nv402c_port_info(&mut self, m: &mut impl Mmio, c: &mut impl Clock)
        -> Result<[u8; crate::scdc::NV402C_PORTS], Error>
    {
        self.nv402c_open(m, c)?;
        let info = self.nv402c_port_info_open(m, c)?;
        self.nv402c_close(m, c)?;
        Ok(info)
    }

    pub fn nv402c_open(&mut self, m: &mut impl Mmio, c: &mut impl Clock) -> Result<(), Error> {
        const OBJECT: u32 = 0x1c2c_0000;
        self.alloc(m, c, CLIENT, SUBDEVICE, OBJECT, crate::scdc::NV40_I2C_CLASS, &[])
    }

    pub fn nv402c_port_info_open(&mut self, m: &mut impl Mmio, c: &mut impl Clock)
        -> Result<[u8; crate::scdc::NV402C_PORTS], Error>
    {
        const OBJECT: u32 = 0x1c2c_0000;
        // The public GET_PORT_INFO command has a 16-byte output-only array.
        // Poisoning it distinguishes a real returned inventory from an RM
        // success that simply copies the request unchanged.
        let reply = self.control(m, c, CLIENT, OBJECT,
            crate::scdc::NV402C_GET_PORT_INFO,
            &crate::scdc::NV402C_PORT_INFO_SENTINEL)?;
        crate::scdc::nv402c_port_info(reply)
    }

    /// One read-only inline SMBus register byte. The caller must first open
    /// NV40_I2C and correlate the selected port to the active HDMI EDID.
    pub fn nv402c_smbus_byte_read_open(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
        port: u8, slave7: u8, register: u8) -> Result<u8, Error>
    {
        const OBJECT: u32 = 0x1c2c_0000;
        let request = crate::scdc::nv402c_byte_read_request(port, slave7, register)?;
        let reply = self.control(m, c, CLIENT, OBJECT,
            crate::scdc::NV402C_I2C_TRANSACTION, &request)?;
        crate::scdc::nv402c_byte_read_reply(&request, reply)
    }

    /// Write only SCDC TMDS_CONFIG on a previously EDID-matched DDC port.
    /// The caller must verify the sink readback before enabling the source.
    pub fn nv402c_tmds_config_write_open(&mut self, m: &mut impl Mmio,
        c: &mut impl Clock, port: u8, value: u8) -> Result<(), Error>
    {
        const OBJECT: u32 = 0x1c2c_0000;
        let request = crate::scdc::nv402c_tmds_config_write_request(port, value)?;
        let reply = self.control(m, c, CLIENT, OBJECT,
            crate::scdc::NV402C_I2C_TRANSACTION, &request)?;
        crate::scdc::nv402c_tmds_config_write_reply(&request, reply)
    }

    pub fn nv402c_close(&mut self, m: &mut impl Mmio, c: &mut impl Clock) -> Result<(), Error> {
        const OBJECT: u32 = 0x1c2c_0000;
        match self.free_receipt(m, c, CLIENT, OBJECT)? {
            FreeReply::Object { client, object } if (client, object) == (CLIENT, OBJECT) => Ok(()),
            _ => Err(Error::Gsp("uncorrelated NV40_I2C free reply")),
        }
    }

    /// Read one bounded register range through the public R535 subdevice I2C
    /// control. This exposes no write command and makes no port assumption.
    pub fn i2c_read_register(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                             port: u32, address: u32, register: u8, out: &mut [u8])
        -> Result<usize, Error>
    {
        let mut telemetry = crate::scdc::RmI2cReadTelemetry::default();
        self.i2c_read_register_observed(m, c, port, address, register, out, &mut telemetry)
    }

    /// As `i2c_read_register`, preserving only the control envelope and the
    /// non-payload parameter prefix. EDID/SCDC data bytes are always redacted.
    pub fn i2c_read_register_observed(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                             port: u32, address: u32, register: u8, out: &mut [u8],
                             telemetry: &mut crate::scdc::RmI2cReadTelemetry)
        -> Result<usize, Error>
    {
        let size = u8::try_from(out.len()).ok()
            .filter(|size| (1..=crate::scdc::RM_I2C_MAX_REG_LEN).contains(size))
            .ok_or(Error::Gsp("R535 register read must contain 1..8 bytes"))?;
        let request = crate::scdc::rm_i2c_read_params(port, address, register, size)?;
        let mut frame = [0; CONTROL_HDR + crate::scdc::RM_I2C_RW_REG_BYTES];
        control_request(&mut frame, CLIENT, SUBDEVICE, crate::scdc::RM_I2C_READ_REG, &request);
        *telemetry = crate::scdc::RmI2cReadTelemetry::default();
        telemetry.request_control.copy_from_slice(&frame[..CONTROL_HDR]);
        telemetry.request_prefix.copy_from_slice(&request[..18]);
        let reply = self.call(m, c, FN_GSP_RM_CONTROL, &frame)?;
        telemetry.reply_len = u16::try_from(reply.len()).unwrap_or(u16::MAX);
        let control_bytes = reply.len().min(CONTROL_HDR);
        telemetry.reply_control[..control_bytes].copy_from_slice(&reply[..control_bytes]);
        telemetry.reply_control_bytes = control_bytes as u8;
        let prefix = reply.get(CONTROL_HDR..).unwrap_or(&[]);
        let prefix_bytes = prefix.len().min(18);
        telemetry.reply_prefix[..prefix_bytes].copy_from_slice(&prefix[..prefix_bytes]);
        telemetry.reply_prefix_bytes = prefix_bytes as u8;
        telemetry.reply_payload_changed = reply.get(CONTROL_HDR + 18..CONTROL_HDR + 18 + usize::from(size))
            .is_some_and(|data| data != &request[18..18 + usize::from(size)]);
        if reply.get(..12) != Some(&frame[..12]) {
            return Err(Error::Gsp("uncorrelated R535 I2C control envelope"));
        }
        match rd32(reply, 12) {
            Some(0) if rd32(reply, 16) == Some(crate::scdc::RM_I2C_RW_REG_BYTES as u32)
                && reply.len() == frame.len() => {}
            Some(status) if status != 0 => return Err(Error::Rm { what: crate::scdc::RM_I2C_READ_REG, status }),
            _ => return Err(Error::Gsp("invalid R535 I2C control reply size")),
        }
        let params = &reply[CONTROL_HDR..];
        let data = crate::scdc::rm_i2c_read_reply(&request, params)?;
        out[..data.len()].copy_from_slice(data);
        Ok(data.len())
    }

    /// R535 internal GR context-buffer inventory. The public 512-byte
    /// control helper cannot carry the fixed 8 × 25 × 8-byte payload.
    /// This is a read-only query; allocation/promotion is separate.
    pub fn gr_context_info(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                           client: u32, subdevice: u32) -> Result<&[u8], Error> {
        const CMD: u32 = 0x20800a32;
        const PARAMS: usize = 8 * 25 * 8;
        let mut frame = [0u8; CONTROL_HDR + PARAMS];
        control_header(&mut frame, client, subdevice, CMD, PARAMS);
        let reply = self.call(m, c, FN_GSP_RM_CONTROL, &frame)?;
        if rd32(reply, 0) != Some(client) || rd32(reply, 4) != Some(subdevice)
            || rd32(reply, 8) != Some(CMD) {
            return Err(Error::Gsp("uncorrelated R535 GR context inventory"));
        }
        match rd32(reply, 12) {
            Some(0) if rd32(reply, 16) == Some(PARAMS as u32)
                && reply.len() == frame.len() => Ok(&reply[CONTROL_HDR..]),
            Some(0) => Err(Error::Gsp("invalid R535 GR context inventory size")),
            Some(status) => Err(Error::Rm { what: CMD, status }),
            None => Err(Error::Gsp("missing R535 GR context status")),
        }
    }

    /// Submit a fully owned R535 GR context to GSP-RM. A correlated success
    /// acknowledges promotion, not GPU execution or permission to free any
    /// underlying context memory.
    ///
    /// # Safety
    /// The caller must hold the original client/channel, all VRAM context
    /// allocations and their VAS mappings in this GPU generation. Keep them
    /// pinned on every error, including an uncertain RPC reply, until a
    /// verified channel teardown or device reset.
    pub unsafe fn promote_gr_context(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
        client: u32, subdevice: u32,
        params: &[u8; crate::gr_context::PROMOTE_BYTES],
    ) -> Result<GrPromotionReceipt, Error> {
        if client != CLIENT || subdevice != SUBDEVICE {
            return Err(Error::Gsp("invalid boot GR promotion identity"));
        }
        unsafe { self.promote_gr_context_for(m, c, client, subdevice, params) }
    }

    /// Promote a context below the supplied retained RM client/subdevice.
    /// A successful reply admits only this context; it does not prove GPU
    /// execution or permit retiring its physical mappings.
    ///
    /// # Safety
    /// The client/subdevice are a correlated live tree in this session; the
    /// caller retains that tree, channel, VAS, mappings and VRAM through an
    /// uncertain reply until teardown or reset is independently verified.
    pub unsafe fn promote_gr_context_for(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
        client: u32, subdevice: u32,
        params: &[u8; crate::gr_context::PROMOTE_BYTES],
    ) -> Result<GrPromotionReceipt, Error> {
        unsafe { self.promote_gr_context_inner(m, c, client, subdevice, params, false) }
    }

    /// The fresh ordinary child requires the full parameter echo observed on
    /// all successful v6 R535 PROMOTE_CTX replies.
    ///
    /// # Safety
    /// Same as `promote_gr_context_for`, with the retained fresh child VMM.
    pub(crate) unsafe fn promote_gr_child_context_for(&mut self, m: &mut impl Mmio,
        c: &mut impl Clock, client: u32, subdevice: u32,
        params: &[u8; crate::gr_context::PROMOTE_BYTES],
    ) -> Result<GrPromotionReceipt, Error> {
        if client != crate::rm_tree::CHILD_CLIENT
            || rd32(params, 40) != Some((crate::gr_context::CONTEXT_COUNT - 1) as u32)
        {
            return Err(Error::Gsp("invalid fresh GR child promotion identity/count"));
        }
        unsafe { self.promote_gr_context_inner(m, c, client, subdevice, params, true) }
    }

    unsafe fn promote_gr_context_inner(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
        client: u32, subdevice: u32, params: &[u8; crate::gr_context::PROMOTE_BYTES],
        require_echo: bool,
    ) -> Result<GrPromotionReceipt, Error> {
        use crate::gr_context::{PROMOTE_BYTES, PROMOTE_CTX};
        let channel = rd32(params, 16).ok_or(Error::Gsp("missing GR promotion channel"))?;
        let count = rd32(params, 40).ok_or(Error::Gsp("missing GR promotion entries"))?;
        if client == 0 || subdevice == 0 || client == subdevice
            || rd32(params, 0) != Some(1)
            || rd32(params, 12) != Some(client) || channel == 0
            || !(1..=16).contains(&count)
        {
            return Err(Error::Gsp("invalid R535 GR promotion identity"));
        }
        let mut frame = [0u8; CONTROL_HDR + PROMOTE_BYTES];
        control_request(&mut frame, client, subdevice, PROMOTE_CTX, params);
        let reply = self.call(m, c, FN_GSP_RM_CONTROL, &frame)?;
        gr_promotion_ack(&frame, reply, require_echo)?;
        Ok(GrPromotionReceipt { client, channel, entries: count })
    }

    /// Nouveau R535's golden-context trigger: allocate AMPERE_B on its
    /// promoted channel, then close that temporary object. The channel and
    /// all context buffers remain owned by the caller on every outcome.
    ///
    /// # Safety
    /// The supplied channel has a correlated golden GR PROMOTE_CTX receipt
    /// in this RM generation. Retain all GPU mappings and VRAM backing even
    /// if either RPC fails or returns an ambiguous acknowledgment.
    pub unsafe fn initialize_golden_gr_object(&mut self, m: &mut impl Mmio,
        c: &mut impl Clock, channel: u32, object: u32,
    ) -> Result<FreeReply, Error> {
        unsafe { self.initialize_golden_gr_object_for(m, c, CLIENT, channel, object) }
    }

    /// Allocate and close the temporary C797 object under a retained client.
    /// The channel, context buffers and VAS stay pinned on every outcome.
    ///
    /// # Safety
    /// `client` owns a correlated promoted golden channel in this session.
    /// The caller keeps the full RM tree, channel and all mappings alive until
    /// verified retirement or reset, including after an ambiguous reply.
    pub unsafe fn initialize_golden_gr_object_for(&mut self, m: &mut impl Mmio,
        c: &mut impl Clock, client: u32, channel: u32, object: u32,
    ) -> Result<FreeReply, Error> {
        const CLASS: u32 = crate::graphics_probe::AMPERE_B;
        if client == 0 || channel == 0 || object == 0
            || [client, DEVICE, SUBDEVICE, channel].contains(&object) {
            return Err(Error::Gsp("invalid golden GR class object identity"));
        }
        if self.poll_events(m, c, 16)? == 16 || self.first_fault().is_some() {
            return Err(Error::Gsp("GSP fault or saturated events before golden class allocation"));
        }
        let mut req = [0u8; ALLOC_HDR];
        alloc_request(&mut req, client, channel, object, CLASS, &[]);
        let reply = self.call(m, c, FN_GSP_RM_ALLOC, &req)?;
        if reply.len() != ALLOC_HDR || reply[..16] != req[..16]
            || rd32(reply, 20) != Some(0)
        {
            return Err(Error::Gsp("uncorrelated golden GR class allocation reply"));
        }
        match rd32(reply, 16) {
            Some(0) => {},
            Some(status) => return Err(Error::Rm { what: CLASS, status }),
            None => return Err(Error::Gsp("missing golden GR class allocation status")),
        }
        if self.poll_events(m, c, 16)? == 16 || self.first_fault().is_some() {
            return Err(Error::Gsp("GSP fault or saturated events after golden class allocation"));
        }
        let free = self.free_receipt(m, c, client, object)?;
        if !matches!(free, FreeReply::Object { client: reply_client, object: reply }
            if reply_client == client && reply == object) {
            return Err(Error::Gsp("uncorrelated golden GR class close reply"));
        }
        Ok(free)
    }

    /// Submit a frame whose caller initialized the parameter area. Large controls
    /// can prepare it directly without a second stack copy of their parameters.
    pub(crate) fn control_frame(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
        client: u32, object: u32, cmd: u32, frame: &mut [u8],
    ) -> Result<&[u8], Error> {
        let want = frame.len().checked_sub(CONTROL_HDR).ok_or(Error::Gsp("short RM control frame"))?;
        control_header(frame, client, object, cmd, want);
        let r = self.call(m, c, FN_GSP_RM_CONTROL, frame)?;
        match rd32(r, 12) {
            Some(0) if r.len() >= CONTROL_HDR + want => Ok(&r[CONTROL_HDR..CONTROL_HDR + want]),
            Some(0) => Err(Error::Gsp("RM_CONTROL reply too short")),
            Some(status) => Err(Error::Rm { what: cmd, status }),
            None => Err(Error::Gsp("RM_CONTROL reply too short")),
        }
    }

    /// Request a work-submit token on the existing channel. R535 may generate
    /// internal token state. This control establishes no USERD or DMA ownership.
    pub fn channel_work_submit_token(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                                     client: u32, channel: u32) -> Result<u32, Error> {
        let request = work_submit_token_request(client, channel);
        let reply = self.call(m, c, FN_GSP_RM_CONTROL, &request)?;
        work_submit_token_ack(&request, reply)
    }

    /// Issue the same token control and retain the exact RM body before
    /// applying reply checks. A transport failure may leave no body available.
    /// Displaying the request does not prove the transport enqueued it.
    pub fn channel_work_submit_token_observed(&mut self, m: &mut impl Mmio,
        c: &mut impl Clock, trace: &mut WorkSubmitTokenTrace) -> Result<u32, Error> {
        trace.reply_len = None;
        let reply = self.call(m, c, FN_GSP_RM_CONTROL, &trace.request)?;
        trace.observe_reply(reply);
        work_submit_token_ack(&trace.request, reply)
    }

    /// Free an RM object (and everything under it).
    pub fn free(&mut self, m: &mut impl Mmio, c: &mut impl Clock, client: u32, object: u32) -> Result<(), Error> {
        self.free_receipt(m, c, client, object).map(|_| ())
    }

    /// R535 rpc_free_v03_00, function 10. Nouveau requests zero output bytes.
    /// Distinguish a header-only acknowledgment from an identified object reply.
    /// Neither establishes GPU idleness or completion of prior DMA.
    pub fn free_receipt(&mut self, m: &mut impl Mmio, c: &mut impl Clock, client: u32, object: u32) -> Result<FreeReply, Error> {
        let mut req = [0u8; 16];
        wr32(&mut req, 0, client);
        wr32(&mut req, 8, object);
        let r = self.call(m, c, FN_FREE, &req)?;
        if r.is_empty() { return Ok(FreeReply::HeaderOnly); }
        if r.len() != req.len() || r[..12] != req[..12] {
            return Err(Error::Gsp("unexpected RM_FREE reply"));
        }
        match rd32(r, 12) {
            Some(0) => Ok(FreeReply::Object { client, object }),
            Some(status) => Err(Error::Rm { what: FN_FREE, status }),
            None => Err(Error::Gsp("missing RM_FREE status")),
        }
    }

    /// Our own client, its device and subdevice: what display and channels hang off.
    pub fn open_device(&mut self, m: &mut impl Mmio, c: &mut impl Clock) -> Result<(), Error> {
        let mut root = [0u8; 108];
        wr32(&mut root, 0, CLIENT);
        wr32(&mut root, 4, 0xffff_ffff); // processID: the kernel's
        // Nouveau's r535_gsp_client_ctor uses the new client as its own parent.
        self.alloc(m, c, CLIENT, CLIENT, CLIENT, NV01_ROOT, &root)?;
        let mut device = [0u8; 56];
        wr32(&mut device, 4, CLIENT); // hClientShare
        self.alloc(m, c, CLIENT, CLIENT, DEVICE, NV01_DEVICE_0, &device)?;
        self.alloc(m, c, CLIENT, DEVICE, SUBDEVICE, NV20_SUBDEVICE_0, &[0u8; 4])
    }

    /// Fetch the inline R535 device class list without passing a host pointer to RM.
    pub fn device_classes(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                          client: u32, device: u32) -> Result<DeviceClasses, Error> {
        let mut request = [0; CONTROL_HDR + CLASS_LIST_PARAMS];
        control_header(&mut request, client, device, CTRL_GPU_GET_CLASSLIST_V2, CLASS_LIST_PARAMS);
        let reply = self.call(m, c, FN_GSP_RM_CONTROL, &request)?;
        if rd32(reply, 0) != Some(client) || rd32(reply, 4) != Some(device)
            || rd32(reply, 8) != Some(CTRL_GPU_GET_CLASSLIST_V2) {
            return Err(Error::Gsp("unexpected RM class list reply"));
        }
        match rd32(reply, 12) {
            Some(0) if rd32(reply, 16) == Some(CLASS_LIST_PARAMS as u32)
                && reply.len() == request.len() => DeviceClasses::parse(&reply[CONTROL_HDR..]),
            Some(status) if status != 0 => Err(Error::Rm { what: CTRL_GPU_GET_CLASSLIST_V2, status }),
            _ => Err(Error::Gsp("invalid RM class list reply length")),
        }
    }

    /// Allocate an empty GPU VA space under the caller's device, as in
    /// r535_mmu_promote_vmm. The caller chooses a fresh object handle and frees it
    /// after any channels and mappings have quiesced. This does not install PDEs.
    pub fn alloc_va_space(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                          client: u32, device: u32, object: u32) -> Result<(), Error> {
        if client == 0 || device == 0 || object == 0 || client == device || object == client || object == device {
            return Err(Error::Gsp("VA space: invalid object handles"));
        }
        // NV_VASPACE_ALLOCATION_PARAMETERS (535.113.01 nvos.h), 48 bytes.
        // GPU_NEW index, no flags, default size and page size, no fixed VA range.
        let mut request = [0u8; ALLOC_HDR + 48];
        alloc_request(&mut request, client, device, object, FERMI_VASPACE_A, &[0; 48]);
        let reply = self.call(m, c, FN_GSP_RM_ALLOC, &request)?;
        acknowledge_va_space_alloc(&request, reply)
    }

    /// The display engine as GSP-RM sees it (heads, windows), from its internal subdevice.
    pub fn display_static_info(&mut self, m: &mut impl Mmio, c: &mut impl Clock, s: &StaticInfo) -> Result<DisplayInfo, Error> {
        let r = self.control(m, c, s.internal_client, s.internal_subdevice, CTRL_INTERNAL_DISPLAY_GET_STATIC_INFO, &[0u8; DISPLAY_STATIC_INFO_SIZE])?;
        Ok(DisplayInfo {
            hw_sys_cap: rd32(r, 0).unwrap_or(0),
            window_mask: rd32(r, 4).unwrap_or(0),
            fb_remapper_enabled: r[8] != 0,
            heads: rd32(r, 12).unwrap_or(0),
            primary_vga: r.get(16).copied().unwrap_or(0) != 0,
            i2c_port: rd32(r, 20).unwrap_or(0),
            internal_active_mask: rd32(r, 24).unwrap_or(0),
        })
    }

    pub fn fifo_devices(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                        s: &StaticInfo, base: u32) -> Result<crate::fifo::DevicePage<'_>, Error> {
        use crate::fifo::{DevicePage, DEVICE_TABLE_BYTES, DEVICE_TABLE_ENTRIES, DEVICE_TABLE_LIMIT};
        if base >= DEVICE_TABLE_LIMIT || base % DEVICE_TABLE_ENTRIES != 0 {
            return Err(Error::Gsp("invalid FIFO base index"));
        }
        let mut request = [0; CONTROL_HDR + DEVICE_TABLE_BYTES];
        let (client, object, cmd) = (s.internal_client, s.internal_subdevice, CTRL_FIFO_GET_DEVICE_INFO_TABLE);
        control_header(&mut request, client, object, cmd, DEVICE_TABLE_BYTES);
        wr32(&mut request, CONTROL_HDR, base);
        let reply = self.call(m, c, FN_GSP_RM_CONTROL, &request)?;
        if rd32(reply, 0) != Some(client) || rd32(reply, 4) != Some(object) || rd32(reply, 8) != Some(cmd) {
            return Err(Error::Gsp("unexpected FIFO table reply"));
        }
        match rd32(reply, 12) {
            Some(0) if rd32(reply, 16) == Some(DEVICE_TABLE_BYTES as u32) && reply.len() == request.len() =>
                DevicePage::parse(&reply[CONTROL_HDR..], base),
            Some(status) if status != 0 => Err(Error::Rm { what: cmd, status }),
            _ => Err(Error::Gsp("invalid FIFO table reply length")),
        }
    }

    pub fn copy_fault_method_buffer_size(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                                         s: &StaticInfo) -> Result<u32, Error> {
        let bytes = self.control(m, c, s.internal_client, s.internal_subdevice,
                                 CTRL_CE_GET_FAULT_METHOD_BUFFER_SIZE, &[0; 4])?;
        rd32(bytes, 0).ok_or(Error::Gsp("missing copy fault method buffer size"))
    }
}

#[derive(Debug)]
pub struct DeviceClasses {
    classes: [u32; MAX_DEVICE_CLASSES],
    count: usize,
}

impl DeviceClasses {
    fn parse(params: &[u8]) -> Result<Self, Error> {
        let count = rd32(params, 0).ok_or(Error::Gsp("missing RM class count"))? as usize;
        if count > MAX_DEVICE_CLASSES { return Err(Error::Gsp("invalid RM class count")); }
        let mut classes = [0; MAX_DEVICE_CLASSES];
        for (index, class) in classes[..count].iter_mut().enumerate() {
            *class = rd32(params, 4 + index * 4).ok_or(Error::Gsp("short RM class list"))?;
        }
        Ok(Self { classes, count })
    }

    pub fn entries(&self) -> &[u32] { &self.classes[..self.count] }
}

#[cfg(test)]
mod class_tests {
    use super::*;

    #[test]
    fn rejects_a_count_beyond_the_fixed_class_array() {
        let mut params = [0; CLASS_LIST_PARAMS];
        wr32(&mut params, 0, (MAX_DEVICE_CLASSES + 1) as u32);
        assert_eq!(DeviceClasses::parse(&params).unwrap_err(), Error::Gsp("invalid RM class count"));
    }
}

#[cfg(test)]
mod gr_alloc_telemetry_tests {
    use super::*;

    #[test]
    fn v157_accepts_only_rm_owned_cid_and_internal_group_outputs() {
        let params = crate::gr_golden::encode_golden_channel_params(0xf1e0_0000,
            crate::layout::Range { addr: 0x0210_0000, size: 0x12000 }).unwrap();
        let mut request = [0u8; ALLOC_HDR + crate::channel::PARAM_BYTES];
        alloc_request(&mut request, CLIENT, DEVICE, 0xf1f0_0000,
            crate::channel::CLASS, &params);
        let mut reply = request;
        wr32(&mut reply, ALLOC_HDR + 0x84, 1); // RM session CID
        wr32(&mut reply, ALLOC_HDR + 0xf0, 0xc9f0_0000); // internal TSG
        assert!(gr_alloc_backing_reply_matches(&request, &reply));
        wr32(&mut reply, ALLOC_HDR + 0x90, 0xdead_beef); // instance base
        assert!(!gr_alloc_backing_reply_matches(&request, &reply));
        reply = request;
        wr32(&mut reply, 20, 0);
        assert!(!gr_alloc_backing_reply_matches(&request, &reply));
        assert!(!gr_alloc_backing_reply_matches(&request, &reply[..ALLOC_HDR]));
    }

    #[test]
    fn reports_exact_length_and_bounded_parameter_differences() {
        let mut request = [0u8; ALLOC_HDR + crate::channel::PARAM_BYTES];
        alloc_request(&mut request, CLIENT, DEVICE, 0xf1f0_0000,
            crate::channel::CLASS, &[0; crate::channel::PARAM_BYTES]);
        let mut reply = request;
        wr32(&mut reply, 16, 0);
        wr32(&mut reply, ALLOC_HDR + 20, 0x1234);
        wr32(&mut reply, ALLOC_HDR + 128, 0x5678);
        let record = GrAllocTelemetry::capture(&request, &reply);
        assert_eq!(record.reply_len, request.len());
        assert_eq!(&record.request[..], &request);
        assert_eq!(&record.reply[..], &reply);
        assert_eq!(record.reply_captured, reply.len());
        assert_eq!(record.reply_param_bytes, Some(crate::channel::PARAM_BYTES as u32));
        assert_eq!(record.changed_words, 2);
        assert_eq!(record.changed[0].unwrap(), GrAllocWordChange {
            offset: 20, requested: 0, returned: 0x1234,
        });
        assert_eq!(record.changed[1].unwrap().offset, 128);
    }

    #[test]
    fn short_reply_does_not_read_absent_words() {
        let request = [0u8; ALLOC_HDR + crate::channel::PARAM_BYTES];
        let record = GrAllocTelemetry::capture(&request, &request[..ALLOC_HDR + 2]);
        assert_eq!(record.reply_len, ALLOC_HDR + 2);
        assert_eq!(record.reply_captured, ALLOC_HDR + 2);
        assert_eq!(&record.reply[..ALLOC_HDR + 2], &request[..ALLOC_HDR + 2]);
        assert_eq!(record.changed_words, 0);
        assert_eq!(record.captured_changes, 0);
    }

    #[test]
    fn caps_logged_changes_without_losing_total_count() {
        let request = [0u8; ALLOC_HDR + crate::channel::PARAM_BYTES];
        let mut reply = request;
        for index in 0..20 {
            wr32(&mut reply, ALLOC_HDR + index * 4, (index + 1) as u32);
        }
        let record = GrAllocTelemetry::capture(&request, &reply);
        assert_eq!(record.changed_words, 20);
        assert_eq!(record.captured_changes, 12);
        assert_eq!(record.changed[11].unwrap().offset, 44);
    }

    #[test]
    fn oversized_reply_keeps_wire_length_and_marks_raw_prefix_incomplete() {
        let request = [0u8; ALLOC_HDR + crate::channel::PARAM_BYTES];
        let mut reply = [0u8; ALLOC_HDR + crate::channel::PARAM_BYTES + 16];
        reply[request.len()] = 0xa5;
        let record = GrAllocTelemetry::capture(&request, &reply);
        assert_eq!(record.reply_len, reply.len());
        assert_eq!(record.reply_captured, request.len());
        assert_eq!(&record.reply[..], &reply[..request.len()]);
    }
}

#[cfg(test)]
mod vas_alloc_reply_tests {
    use super::*;

    #[test]
    fn accepts_only_correlated_r535_vas_allocation_forms() {
        let mut request = [0u8; ALLOC_HDR + 48];
        alloc_request(&mut request, 0xc1d0_0002, DEVICE, 0x90f1_0000,
            FERMI_VASPACE_A, &[0; 48]);
        let mut reply = request;
        assert!(acknowledge_va_space_alloc(&request, &reply).is_ok());
        assert!(acknowledge_va_space_alloc(&request, &reply[..ALLOC_HDR]).is_ok());
        wr32(&mut reply, 8, 0x90f1_0001);
        assert!(acknowledge_va_space_alloc(&request, &reply).is_err());
        reply = request;
        wr32(&mut reply, 16, 31);
        assert!(matches!(acknowledge_va_space_alloc(&request, &reply),
            Err(Error::Rm { status: 31, .. })));
        reply = request;
        wr32(&mut reply, 20, 47);
        assert!(acknowledge_va_space_alloc(&request, &reply).is_err());
        assert!(acknowledge_va_space_alloc(&request, &request[..ALLOC_HDR - 1]).is_err());
    }
}

#[cfg(test)]
mod gr_channel_control_tests {
    use super::*;

    #[test]
    fn r535_bind_control_layout() {
        let mut bind = [0u8; CONTROL_HDR + 4];
        control_request(&mut bind, CLIENT, 0xf1f0_0008, CTRL_GPFIFO_BIND,
            &1u32.to_le_bytes());
        assert_eq!(rd32(&bind, 8), Some(0xa06f_0104));
        assert_eq!(rd32(&bind, 16), Some(4));
        assert_eq!(rd32(&bind, CONTROL_HDR), Some(1));
        assert!(bind_ack(&bind, CLIENT, 0xf1f0_0008, 1u32.to_le_bytes()).is_ok());

        let mut wrong_engine = bind;
        wr32(&mut wrong_engine, CONTROL_HDR, 2);
        assert_eq!(bind_ack(&wrong_engine, CLIENT, 0xf1f0_0008, 1u32.to_le_bytes()),
            Err(Error::Gsp("GR BIND reply engine differs from request")));
    }

    #[test]
    fn r535_gr_schedule_matches_captured_exchange() {
        let bound = GrBindReceipt {
            client: crate::rm_tree::CHILD_CLIENT, channel: 0xf1f0_0010, engine: 1,
        };
        // x17 v6 control.bin RM bodies at records 0x1a00 and 0x1a52.
        let captured = [
            0x03, 0x00, 0xd0, 0xc1, 0x10, 0x00, 0xf0, 0xf1,
            0x03, 0x01, 0x6f, 0xa0, 0x00, 0x00, 0x00, 0x00,
            0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
        ];
        assert_eq!(gr_schedule_request(bound), captured);
        assert!(gr_schedule_ack(&captured, bound).is_ok());

        let mut wrong_identity = captured;
        for (at, wrong) in [(0, CLIENT), (4, 0xf1f0_0018), (8, CTRL_GPFIFO_BIND)] {
            wr32(&mut wrong_identity, at, wrong);
            assert!(gr_schedule_ack(&wrong_identity, bound).is_err());
            wrong_identity = captured;
        }
        for (at, wrong) in [(CONTROL_HDR, 0), (CONTROL_HDR + 1, 1)] {
            let mut wrong_echo = captured;
            wrong_echo[at] = wrong;
            assert_eq!(gr_schedule_ack(&wrong_echo, bound),
                Err(Error::Gsp("GR SCHEDULE reply flags differ from request")));
        }

        assert!(gr_schedule_ack(&captured[..CONTROL_HDR + 1], bound).is_err());
        let mut padded = [0; CONTROL_HDR + 8];
        padded[..captured.len()].copy_from_slice(&captured);
        assert!(gr_schedule_ack(&padded, bound).is_err());
        wr32(&mut padded, 16, 8);
        assert!(gr_schedule_ack(&padded, bound).is_err());
        let mut wrong_size = captured;
        wr32(&mut wrong_size, 16, 1);
        assert!(gr_schedule_ack(&wrong_size, bound).is_err());

        let mut failed = captured;
        wr32(&mut failed, 12, 0x1f);
        assert_eq!(gr_schedule_ack(&failed, bound),
            Err(Error::Rm { what: CTRL_GPFIFO_SCHEDULE, status: 0x1f }));
    }

    #[test]
    fn fresh_bind_rejects_a_boot_reply_with_the_same_handle() {
        let client = crate::rm_tree::CHILD_CLIENT;
        let channel = 0xf1f0_0008;
        let engine = 1u32.to_le_bytes();
        let mut reply = [0; CONTROL_HDR + 4];
        control_request(&mut reply, client, channel, CTRL_GPFIFO_BIND, &engine);
        assert!(bind_ack(&reply, client, channel, engine).is_ok());
        wr32(&mut reply, 0, CLIENT);
        assert!(bind_ack(&reply, client, channel, engine).is_err());
    }

    #[test]
    fn fresh_gr_promotion_request_matches_v6_body() {
        use crate::gr_context::{self, PromoteEntry, PROMOTE_BYTES, PROMOTE_CTX};
        let entries = [
            (0, 0x8020020000, 0x1f1a40000, 0x133000),
            (4, 0x8020160000, 0, 0),
            (2, 0x802001b000, 0x1f28ba000, 0x5000),
            (3, 0x8020180000, 0, 0),
            (5, 0x8021000000, 0, 0),
            (6, 0x8020190000, 0, 0),
            (9, 0x8020210000, 0, 0),
            (10, 0x8020220000, 0, 0),
        ].map(|(id, gpu_virtual, gpu_physical, bytes)| PromoteEntry {
            id, gpu_virtual, gpu_physical, bytes,
            physical_attr: if bytes != 0 { 4 } else { 0 },
            initialize: bytes != 0, nonmapped: false,
        });
        let client = crate::rm_tree::CHILD_CLIENT;
        let channel = 0xf1f0_0010;
        let params = gr_context::encode_fresh_child_promotion(client, channel, &entries).unwrap();
        let mut frame = [0; CONTROL_HDR + PROMOTE_BYTES];
        control_request(&mut frame, client, SUBDEVICE, PROMOTE_CTX, &params);
        let fixture = include_bytes!("../tests/fixtures/r535_promote_ctx_v6_child_request.bin");
        assert_eq!(&frame, fixture);
        assert!(gr_promotion_ack(&frame, fixture, true).is_ok());

        let mut wrong_inactive_id = *fixture;
        wrong_inactive_id[CONTROL_HDR + 332] = 0;
        assert!(gr_promotion_ack(&frame, &wrong_inactive_id, true).is_err());

        let legacy = gr_context::encode_promotion(client, channel, &entries).unwrap();
        let mut without_inactive_id = params;
        without_inactive_id[332..334].fill(0);
        assert_eq!(legacy, without_inactive_id);
    }

    #[test]
    fn fresh_gr_promotion_requires_the_exact_560_byte_echo() {
        use crate::gr_context::{PROMOTE_BYTES, PROMOTE_CTX};
        let client = crate::rm_tree::CHILD_CLIENT;
        let mut params = [0; PROMOTE_BYTES];
        wr32(&mut params, 0, 1);
        wr32(&mut params, 12, client);
        wr32(&mut params, 16, 0xf1f0_0010);
        wr32(&mut params, 40, 8);
        let mut request = [0; CONTROL_HDR + PROMOTE_BYTES];
        control_request(&mut request, client, SUBDEVICE, PROMOTE_CTX, &params);
        assert!(gr_promotion_ack(&request, &request, true).is_ok());
        for at in [0, 4, 8, CONTROL_HDR + 12, CONTROL_HDR + 16, CONTROL_HDR + 40,
            CONTROL_HDR + 48, request.len() - 1] {
            let mut changed = request;
            changed[at] ^= 1;
            assert!(gr_promotion_ack(&request, &changed, true).is_err());
        }
        assert!(gr_promotion_ack(&request, &request[..request.len() - 1], true).is_err());
        let mut changed = request;
        changed[CONTROL_HDR + 48] ^= 1;
        assert!(gr_promotion_ack(&request, &changed, false).is_ok());
        let mut failed = request;
        wr32(&mut failed, 12, 0x1f);
        assert_eq!(gr_promotion_ack(&request, &failed, true),
            Err(Error::Rm { what: PROMOTE_CTX, status: 0x1f }));
    }

    #[test]
    fn work_token_trace_preserves_bodies_and_rejects_wrong_identity() {
        let mut trace = WorkSubmitTokenTrace::new(crate::rm_tree::CHILD_CLIENT, 0xf1f0_0020);
        let mut reply = *trace.request();
        assert_eq!(reply, [
            0x03, 0x00, 0xd0, 0xc1, 0x20, 0x00, 0xf0, 0xf1,
            0x08, 0x01, 0x6f, 0xc3, 0, 0, 0, 0,
            4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ]);
        assert_eq!(trace.reply_len(), None);
        assert_eq!(work_submit_token_ack(trace.request(), &reply), Ok(0));
        wr32(&mut reply, CONTROL_HDR, 0x20);
        trace.observe_reply(&reply);
        assert_eq!(trace.reply(), Some(reply.as_slice()));
        assert_eq!(work_submit_token_ack(trace.request(), &reply), Ok(0x20));
        for at in [0, 4, 8, 16] {
            let mut malformed = reply;
            malformed[at] ^= 1;
            assert!(work_submit_token_ack(trace.request(), &malformed).is_err());
        }
        assert!(work_submit_token_ack(trace.request(), &reply[..27]).is_err());
        wr32(&mut reply, 12, 0x1f);
        trace.observe_reply(&reply);
        assert_eq!(trace.reply(), Some(reply.as_slice()));
        assert_eq!(work_submit_token_ack(trace.request(), &reply),
            Err(Error::Rm { what: CTRL_GPFIFO_GET_WORK_SUBMIT_TOKEN, status: 0x1f }));
        trace.observe_reply(&[0; WORK_SUBMIT_TOKEN_BODY_BYTES + 1]);
        assert_eq!(trace.reply_len(), Some(WORK_SUBMIT_TOKEN_BODY_BYTES + 1));
        assert_eq!(trace.reply(), None);
    }

    #[test]
    fn c7c0_requires_exact_parent_object_and_zero_parameter_reply() {
        let scheduled = GrScheduleReceipt {
            client: crate::rm_tree::CHILD_CLIENT, channel: 0xf1f0_0010, engine: 1,
        };
        let request = compute_object_request(scheduled, 0xbeff_00c0);
        // x17 v6 control.bin fn103 bodies at records 0x2274 and 0x22cc.
        let captured = [
            0x03, 0x00, 0xd0, 0xc1, 0x10, 0x00, 0xf0, 0xf1,
            0xc0, 0x00, 0xff, 0xbe, 0xc0, 0xc7, 0x00, 0x00,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        assert_eq!(request, captured);
        assert!(compute_object_ack(&request, &captured).is_ok());
        for at in [0, 4, 8, 12, 20, 24, 28] {
            let mut changed = captured;
            changed[at] ^= 1;
            assert!(compute_object_ack(&request, &changed).is_err());
        }
        assert!(compute_object_ack(&request, &captured[..ALLOC_HDR - 1]).is_err());

        let boot = compute_object_request(GrScheduleReceipt { client: CLIENT, ..scheduled },
            0xbeff_00c0);
        let mut boot_reply = boot;
        boot_reply[28] = 1;
        assert!(compute_object_ack(&boot, &boot_reply).is_ok());

        let mut failure = request;
        wr32(&mut failure, 16, 0x1f);
        assert_eq!(compute_object_ack(&request, &failure),
            Err(Error::Rm { what: 0xc7c0, status: 0x1f }));
    }
}

/// Transport evidence from RM_FREE. Callers must retain backing after an
/// uncertain transaction and independently establish channel quiescence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreeReply {
    HeaderOnly,
    Object { client: u32, object: u32 },
}

/// Correlated RM acknowledgments only. Neither grants permission to publish
/// a GPFIFO entry or retire a backing lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrBindReceipt { client: u32, channel: u32, engine: u32 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrScheduleReceipt { client: u32, channel: u32, engine: u32 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComputeObjectReceipt { client: u32, channel: u32, object: u32 }

impl GrBindReceipt {
    pub fn client(self) -> u32 { self.client }
    pub fn channel(self) -> u32 { self.channel }
    pub fn engine(self) -> u32 { self.engine }
}
impl GrScheduleReceipt {
    pub fn client(self) -> u32 { self.client }
    pub fn channel(self) -> u32 { self.channel }
    pub fn engine(self) -> u32 { self.engine }

    pub(crate) fn matches_promoted(self, promoted: crate::gr_golden::PromotedGrChannel) -> bool {
        self.engine == 1 && self.client == promoted.client() && self.channel == promoted.channel()
    }

    pub(crate) fn valid_object_handle(self, object: u32) -> bool {
        ![0, self.client, DEVICE, SUBDEVICE, self.channel].contains(&object)
            && (self.client != crate::rm_tree::CHILD_CLIENT || object != crate::r535_vas::VAS_HANDLE)
    }
}
impl ComputeObjectReceipt {
    pub fn client(self) -> u32 { self.client }
    pub fn channel(self) -> u32 { self.channel }
    pub fn object(self) -> u32 { self.object }
}

/// Correlated R535 GR context promotion control reply. All physical and GPU
/// mappings remain the caller's responsibility after this receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrPromotionReceipt {
    client: u32,
    channel: u32,
    entries: u32,
}

impl GrPromotionReceipt {
    pub fn client(self) -> u32 { self.client }
    pub fn channel(self) -> u32 { self.channel }
    pub fn entries(self) -> u32 { self.entries }
}

/// `rpc_gsp_rm_alloc_v03_00` + params.
pub fn alloc_request(out: &mut [u8], client: u32, parent: u32, object: u32, class: u32, params: &[u8]) {
    out[..ALLOC_HDR].fill(0);
    wr32(out, 0, client);
    wr32(out, 4, parent);
    wr32(out, 8, object);
    wr32(out, 12, class);
    wr32(out, 20, params.len() as u32);
    out[ALLOC_HDR..ALLOC_HDR + params.len()].copy_from_slice(params);
}

fn channel_control_ack(reply: &[u8], client: u32, channel: u32,
    command: u32, param_bytes: usize) -> Result<(), Error> {
    if reply.len() < CONTROL_HDR || rd32(reply, 0) != Some(client)
        || rd32(reply, 4) != Some(channel) || rd32(reply, 8) != Some(command) {
        return Err(Error::Gsp("uncorrelated GR channel control reply"));
    }
    match rd32(reply, 12) {
        Some(0) if reply.len() == CONTROL_HDR + param_bytes
            && rd32(reply, 16) == Some(param_bytes as u32) => Ok(()),
        Some(0) => Err(Error::Gsp("unexpected GR channel control reply length")),
        Some(status) => Err(Error::Rm { what: command, status }),
        None => Err(Error::Gsp("missing GR channel control status")),
    }
}

fn bind_ack(reply: &[u8], client: u32, channel: u32, engine: [u8; 4]) -> Result<(), Error> {
    channel_control_ack(reply, client, channel, CTRL_GPFIFO_BIND, engine.len())?;
    if reply[CONTROL_HDR..] != engine {
        return Err(Error::Gsp("GR BIND reply engine differs from request"));
    }
    Ok(())
}

fn work_submit_token_request(client: u32, channel: u32) -> [u8; WORK_SUBMIT_TOKEN_BODY_BYTES] {
    let mut req = [0; WORK_SUBMIT_TOKEN_BODY_BYTES];
    control_request(&mut req, client, channel, CTRL_GPFIFO_GET_WORK_SUBMIT_TOKEN, &[0; 4]);
    req
}

fn work_submit_token_ack(request: &[u8; WORK_SUBMIT_TOKEN_BODY_BYTES],
    reply: &[u8]) -> Result<u32, Error> {
    let cmd = CTRL_GPFIFO_GET_WORK_SUBMIT_TOKEN;
    if reply.get(..12) != Some(&request[..12]) {
        return Err(Error::Gsp("work submit token: unexpected RM_CONTROL reply"));
    }
    match rd32(reply, 12) {
        Some(0) if rd32(reply, 16) == Some(4) && reply.len() == request.len() =>
            rd32(reply, CONTROL_HDR).ok_or(Error::Gsp("work submit token: missing token")),
        Some(status) if status != 0 => Err(Error::Rm { what: cmd, status }),
        _ => Err(Error::Gsp("work submit token: bad parameter length")),
    }
}

fn gr_promotion_ack(request: &[u8; CONTROL_HDR + crate::gr_context::PROMOTE_BYTES],
    reply: &[u8], require_echo: bool) -> Result<(), Error> {
    use crate::gr_context::{PROMOTE_BYTES, PROMOTE_CTX};
    if reply.get(..12) != Some(&request[..12]) {
        return Err(Error::Gsp("uncorrelated R535 GR promotion reply"));
    }
    match rd32(reply, 12) {
        Some(0) if rd32(reply, 16) == Some(PROMOTE_BYTES as u32)
            && reply.len() == request.len() => {},
        Some(0) => return Err(Error::Gsp("invalid R535 GR promotion reply size")),
        Some(status) => return Err(Error::Rm { what: PROMOTE_CTX, status }),
        None => return Err(Error::Gsp("missing R535 GR promotion status")),
    }
    if require_echo && reply[CONTROL_HDR..] != request[CONTROL_HDR..] {
        return Err(Error::Gsp("fresh GR child promotion reply differs from request"));
    }
    Ok(())
}

fn gr_schedule_request(bound: GrBindReceipt) -> [u8; CONTROL_HDR + GR_SCHEDULE_ENABLE.len()] {
    let mut frame = [0; CONTROL_HDR + GR_SCHEDULE_ENABLE.len()];
    control_request(&mut frame, bound.client, bound.channel, CTRL_GPFIFO_SCHEDULE,
        &GR_SCHEDULE_ENABLE);
    frame
}

fn gr_schedule_ack(reply: &[u8], bound: GrBindReceipt) -> Result<(), Error> {
    channel_control_ack(reply, bound.client, bound.channel, CTRL_GPFIFO_SCHEDULE,
        GR_SCHEDULE_ENABLE.len())?;
    if reply[CONTROL_HDR..] != GR_SCHEDULE_ENABLE {
        return Err(Error::Gsp("GR SCHEDULE reply flags differ from request"));
    }
    Ok(())
}

fn compute_object_request(scheduled: GrScheduleReceipt, object: u32) -> [u8; ALLOC_HDR] {
    let mut frame = [0; ALLOC_HDR];
    alloc_request(&mut frame, scheduled.client, scheduled.channel, object,
        crate::compute_probe::COMPUTE_CLASS, &[]);
    frame
}

fn compute_object_ack(request: &[u8; ALLOC_HDR], reply: &[u8]) -> Result<(), Error> {
    let class = crate::compute_probe::COMPUTE_CLASS;
    if reply.len() != ALLOC_HDR || reply[..16] != request[..16]
        || rd32(reply, 20) != Some(0) {
        return Err(Error::Gsp("uncorrelated C7C0 allocation reply"));
    }
    match rd32(reply, 16) {
        // All six successful v6 ordinary-child exchanges echo the full
        // parameterless ALLOC body, including the trailing zero words.
        Some(0) if rd32(request, 0) == Some(crate::rm_tree::CHILD_CLIENT)
            && reply != request =>
                Err(Error::Gsp("fresh C7C0 allocation reply differs from request")),
        Some(0) => Ok(()),
        Some(status) => Err(Error::Rm { what: class, status }),
        None => Err(Error::Gsp("missing C7C0 allocation status")),
    }
}

/// `rpc_gsp_rm_control_v03_00` + params.
pub fn control_request(out: &mut [u8], client: u32, object: u32, cmd: u32, params: &[u8]) {
    control_header(out, client, object, cmd, params.len());
    out[CONTROL_HDR..CONTROL_HDR + params.len()].copy_from_slice(params);
}

pub(crate) fn control_header(out: &mut [u8], client: u32, object: u32, cmd: u32, size: usize) {
    out[..CONTROL_HDR].fill(0);
    wr32(out, 0, client);
    wr32(out, 4, object);
    wr32(out, 8, cmd);
    wr32(out, 16, size as u32);
}

const MAX_FB_REGIONS: usize = 16;

/// A framebuffer address interval from R535 ctrl2080fb.h. Both endpoints are inclusive.
/// These are GPU-local addresses. Discovery does not reserve memory for a client.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FbRegion {
    pub base: u64,
    pub limit: u64,
    /// Number of bytes RM asks clients to leave available somewhere in this region.
    pub reserved: u64,
    pub protected: bool,
    pub supports_compressed: bool,
    /// Supports isochronous surfaces (display, cursor, video).
    pub supports_iso: bool,
}

impl FbRegion {
    /// R535's region filter for the host VRAM heap used by display instance memory.
    /// Allocation still requires an owner to reserve an available extent.
    pub fn display_heap_eligible(&self) -> bool {
        self.fully_usable() && self.supports_compressed && self.supports_iso
    }

    fn fully_usable(&self) -> bool { self.reserved == 0 && !self.protected }
}

/// The parts of `GspStaticConfigInfo` the driver uses so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StaticInfo {
    pub name: [u8; 64],
    pub short_name: [u8; 64],
    pub fb_length: u64,
    pub fb_bus_width: u32,
    pub fb_ram_type: u32,
    pub l2_cache_size: u32,
    pub gpcs: u32,
    pub tpcs: u32,
    pub mobile: bool,
    pub vbios_valid: bool,
    pub vbios_sub_vendor: u32,
    pub vbios_sub_device: u32,
    pub bar1_pde_base: u64,
    pub bar2_pde_base: u64,
    /// Video memory the driver may use (regions neither reserved nor protected).
    pub fb_usable: u64,
    pub fb_regions: u32,
    region_table: [FbRegion; MAX_FB_REGIONS],
    region_count: usize,
    pub internal_client: u32,
    pub internal_device: u32,
    pub internal_subdevice: u32,
}

impl StaticInfo {
    /// All reported intervals in firmware order, including reserved and protected ones.
    pub fn regions(&self) -> &[FbRegion] { &self.region_table[..self.region_count] }

    /// Intervals counted in fb_usable, before any driver-side reservations.
    pub fn usable_regions(&self) -> impl Iterator<Item = &FbRegion> {
        self.regions().iter().filter(|region| region.fully_usable())
    }

    pub fn parse(b: &[u8]) -> Result<StaticInfo, Error> {
        if b.len() < STATIC_INFO_SIZE { return Err(Error::Gsp("GET_GSP_STATIC_INFO reply too short")); }
        let mut name = [0u8; 64];
        name.copy_from_slice(&b[1820..1884]);
        let mut short_name = [0u8; 64];
        short_name.copy_from_slice(&b[1884..1948]);
        let gpc_mask = rd32(b, 292).unwrap_or(0);
        let (mut gpcs, mut tpcs) = (0, 0);
        for g in 0..32 {
            if gpc_mask & (1 << g) != 0 {
                gpcs += 1;
                tpcs += rd32(b, 296 + g * 8 + 4).unwrap_or(0).count_ones();
            }
        }
        // NV2080_CTRL_CMD_FB_GET_FB_REGION_INFO_PARAMS: count, then 16 regions of 48 bytes.
        let regions = rd32(b, 840).unwrap_or(0);
        if regions as usize > MAX_FB_REGIONS { return Err(Error::Gsp("too many FB regions")); }
        let mut region_table = [FbRegion::default(); MAX_FB_REGIONS];
        let mut usable = 0u64;
        for i in 0..regions as usize {
            let r = 848 + i * 48;
            let region = FbRegion {
                base: rd64(b, r).unwrap_or(0),
                limit: rd64(b, r + 8).unwrap_or(0),
                reserved: rd64(b, r + 16).unwrap_or(0),
                supports_compressed: b[r + 28] != 0,
                supports_iso: b[r + 29] != 0,
                protected: b[r + 30] != 0,
            };
            let size = region.limit.checked_sub(region.base).and_then(|n| n.checked_add(1))
                .ok_or(Error::Gsp("invalid FB region extent"))?;
            if region.reserved > size { return Err(Error::Gsp("FB reservation exceeds extent")); }
            if region_table[..i].iter().any(|prior| region.base <= prior.limit && prior.base <= region.limit) {
                return Err(Error::Gsp("overlapping FB regions"));
            }
            if region.fully_usable() {
                usable = usable.checked_add(size).ok_or(Error::Gsp("FB region total overflow"))?;
            }
            region_table[i] = region;
        }
        Ok(StaticInfo {
            name, short_name,
            fb_length: rd64(b, 1752).unwrap_or(0),
            fb_bus_width: rd32(b, 1764).unwrap_or(0),
            fb_ram_type: rd32(b, 1768).unwrap_or(0),
            l2_cache_size: rd32(b, 1776).unwrap_or(0),
            gpcs, tpcs,
            mobile: b[2084] != 0,
            vbios_valid: b[2104] != 0,
            vbios_sub_vendor: rd32(b, 2108).unwrap_or(0),
            vbios_sub_device: rd32(b, 2112).unwrap_or(0),
            bar1_pde_base: rd64(b, 2088).unwrap_or(0),
            bar2_pde_base: rd64(b, 2096).unwrap_or(0),
            fb_usable: usable,
            fb_regions: regions,
            region_table,
            region_count: regions as usize,
            internal_client: rd32(b, 2152).unwrap_or(0),
            internal_device: rd32(b, 2156).unwrap_or(0),
            internal_subdevice: rd32(b, 2160).unwrap_or(0),
        })
    }

    /// The marketing name ("NVIDIA GeForce RTX 3070 Laptop GPU"), up to its NUL.
    pub fn name_str(&self) -> &str { c_str(&self.name) }
    pub fn short_name_str(&self) -> &str { c_str(&self.short_name) }
}

fn c_str(b: &[u8]) -> &str {
    let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    core::str::from_utf8(&b[..end]).unwrap_or("?")
}

/// `NV2080_CTRL_INTERNAL_DISPLAY_GET_STATIC_INFO_PARAMS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DisplayInfo {
    pub hw_sys_cap: u32,
    pub window_mask: u32,
    pub fb_remapper_enabled: bool,
    pub heads: u32,
    pub primary_vga: bool,
    pub i2c_port: u32,
    pub internal_active_mask: u32,
}

#[cfg(test)]
mod error_log_tests {
    use super::*;

    #[test]
    fn r535_os_error_log_layout() {
        let mut body = [0u8; 12 + 0x100];
        body[0..4].copy_from_slice(&13u32.to_le_bytes());
        body[4..8].copy_from_slice(&0u32.to_le_bytes());
        body[8..12].copy_from_slice(&8u32.to_le_bytes());
        body[12..28].copy_from_slice(b"Graphics SM Warp");
        let log = ErrorLog::decode(rpc::EV_OS_ERROR_LOG, &body).unwrap();
        assert_eq!((log.exception, log.runlist, log.chid, log.text()), (13, 0, 8, "Graphics SM Warp"));
        assert!(ErrorLog::decode(rpc::EV_RC_TRIGGERED, &body).is_none());
        assert!(ErrorLog::decode(rpc::EV_OS_ERROR_LOG, &body[..8]).is_none());
        let unterminated = [0x41u8; 12 + 0x100];
        assert_eq!(ErrorLog::decode(rpc::EV_OS_ERROR_LOG, &unterminated).unwrap().text().len(), 120);
    }
}
