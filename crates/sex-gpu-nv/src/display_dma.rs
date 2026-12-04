// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Offline R535 GA104 display DMA channel setup for a fresh coherent 4 KiB
//! pushbuffer. The memory owner must keep each DMA page pinned and mapped to
//! this GPU for the entire channel lifetime, including failed setup recovery.
use crate::{rd32, rm, wr32, wr64, Error};
use core::sync::atomic::{fence, Ordering};

const CORE_USER: u32 = 0x680000;
const WINDOW_USER: u32 = 0x690000;
const USER_PAGE_BYTES: u32 = 0x1000;
// Nouveau 6.13.8 nv50_dmac_kick uses the NV507C PTR field for R535.
const CURSOR_SHIFT: u32 = 2;
const CURSOR_DWORDS: u32 = 1024;

/// Decode the C67D/C67E user-aperture PUT or GET register into a dword index.
pub fn user_cursor(register: u32) -> u32 {
    (register >> CURSOR_SHIFT) & (CURSOR_DWORDS - 1)
}

pub const PUSHBUFFER_CONTROL: u32 = 0x2080_0a58;
pub const DISPLAY_ROOT_CLASS: u32 = 0xc670;

#[derive(Clone, Copy)]
pub enum Channel {
    Core,
    Window(u8),
}

/// Send the control to the firmware's internal subdevice first. Allocate the
/// channel under the caller's GA102_DISP root only after the control succeeds.
pub struct Setup {
    pub pushbuffer: [u8; 40],
    pub alloc: [u8; rm::ALLOC_HDR + 32],
}

pub fn fresh_coherent_channel(
    channel: Channel,
    windows: u32,
    client: u32,
    display_root: u32,
    dma_page: u64,
) -> Result<Setup, Error> {
    let (class, instance) = match channel {
        Channel::Core => (0xc67d, 0),
        Channel::Window(w) if w < 8 && windows & (1 << w) != 0 => (0xc67e, u32::from(w)),
        Channel::Window(_) => return Err(Error::Gsp("unavailable GA104 display window")),
    };
    // Use only a low contiguous page from the GPU DMA mapping.
    if client == 0
        || display_root == 0
        || dma_page == 0
        || dma_page & 0xfff != 0
        || dma_page >= 1 << 40
    {
        return Err(Error::Gsp("invalid display DMA channel inputs"));
    }
    let mut pushbuffer = [0; 40];
    wr32(&mut pushbuffer, 0, 1); // ADDR_SYSMEM
    wr64(&mut pushbuffer, 8, dma_page);
    wr64(&mut pushbuffer, 16, 4095); // inclusive limit relative to base
    wr32(&mut pushbuffer, 24, 1); // cache snoop
    wr32(&mut pushbuffer, 28, class);
    wr32(&mut pushbuffer, 32, instance);
    pushbuffer[36] = 1;
    let mut params = [0; 32]; // fresh PUT/GET offset = 0
    wr32(&mut params, 0, instance);
    let mut alloc = [0; rm::ALLOC_HDR + 32];
    rm::alloc_request(
        &mut alloc,
        client,
        display_root,
        (class << 16) | instance,
        class,
        &params,
    );
    Ok(Setup { pushbuffer, alloc })
}

impl Setup {
    /// After the RPC layer verifies the RM_ALLOC function and transport status,
    /// check the correlated allocation header. No returned class params needed.
    pub fn check_alloc_reply(&self, reply: &[u8]) -> Result<(), Error> {
        if reply.len() < rm::ALLOC_HDR || reply[..16] != self.alloc[..16] {
            return Err(Error::Gsp("mismatched display DMA allocation reply"));
        }
        let status = rd32(reply, 16).unwrap();
        if status != 0 {
            return Err(Error::Rm {
                what: rd32(&self.alloc, 12).unwrap(),
                status,
            });
        }
        Ok(())
    }
}

/// Last attempted operation. Each preceding operation has a correlated receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelStage {
    Reserved,
    RootAllocation,
    CoreRegistration,
    CoreAllocation,
    WindowRegistration,
    WindowAllocation,
    Open,
    Staged,
    CommitUnconfirmed,
    Completed,
}

/// Holds distinct service-lifetime DMA pages even after a partial failure.
/// Dropping this value provides no mechanism for reclaiming either page.
pub struct DisplayChannels {
    pages: [crate::Dma<'static>; 2],
    setups: [Setup; 2],
    stage: ChannelStage,
    window: u8,
    notified: Option<(crate::scanout::ScanoutPuts, u8, u32, crate::scanout::HdmiMode)>,
    completed_core_put: Option<u32>,
    completed_window_put: Option<u32>,
    window_alternate: bool,
    crc_probe_trace: Option<CrcProbeTrace>,
    owner_kick: Option<[u32; 4]>,
    isolated_arm: Option<CoreArmReadback>,
    isolated_init: Option<CoreInitReadback>,
    isolated_init_idle: Option<CoreInitReadback>,
    isolated_fe_trace: Option<FeTrace>,
    owner_fe_trace: Option<FeTrace>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoreArmReadback {
    pub get: u32,
    pub context: u32,
    pub notifier_control: u32,
    pub fe: u32,
    pub exception: [u32; 3],
    pub notifier: [u32; 4],
}

/// Raw FE and USERD observations around the opt-in C67D CRC publication.
/// These are retained even when a failed submission parks the GPU epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrcProbeTrace {
    pub context: u32,
    pub control: u32,
    pub cursor_before: [u32; 2],
    pub cursor_after: [u32; 2],
    pub exception_before: [u32; 3],
    pub exception_after: [u32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoreInitReadback {
    pub get: u32,
    pub fe: u32,
    pub exception: [u32; 3],
    pub notifier: [u32; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeTrace {
    pub first: u32,
    pub last: u32,
    pub samples: u32,
    pub transitions: u32,
    pub notifier_write_pending_seen: bool,
    pub stage1_seen: u16,
    pub stage2_seen: u16,
    pub channel_state_seen: u32,
    pub get: u32,
    pub exception: [u32; 3],
    pub event_error: u32,
}

impl FeTrace {
    fn observe(&mut self, fe: u32) {
        if self.samples == 0 { self.first = fe; }
        else if self.last != fe { self.transitions += 1; }
        self.last = fe;
        self.samples += 1;
        self.notifier_write_pending_seen |= fe & (1 << 27) != 0;
        self.stage1_seen |= 1 << (fe & 0xf);
        self.stage2_seen |= 1 << ((fe >> 4) & 0xf);
        self.channel_state_seen |= 1 << ((fe >> 16) & 0x1f);
    }
}

impl DisplayChannels {
    /// Reserve both fresh pages and the fixed root/channel handle set in the
    /// instance's GPU epoch. This operation has no hardware side effects.
    pub fn reserve(
        owner: &mut crate::display_vram::DisplayVram,
        window: u8,
        windows: u32,
        core_page: crate::Dma<'static>,
        window_page: crate::Dma<'static>,
    ) -> Result<Self, Error> {
        let i = owner
            .instance_mut()
            .ok_or(Error::Gsp("missing display instance"))?;
        if i.common_stage() != crate::display::CommonStage::Open || i.channels_reserved {
            return Err(Error::Gsp("display channels unavailable"));
        }
        if core_page.len() != 4096 || window_page.len() != 4096 || core_page.bus == window_page.bus
        {
            return Err(Error::Gsp(
                "display channels require two distinct DMA pages",
            ));
        }
        let encode = |ch, page| {
            fresh_coherent_channel(ch, windows, rm::CLIENT, DISPLAY_ROOT_CLASS << 16, page)
        };
        let setups = [
            encode(Channel::Core, core_page.bus)?,
            encode(Channel::Window(window), window_page.bus)?,
        ];
        i.channels_reserved = true;
        Ok(Self {
            pages: [core_page, window_page],
            setups,
            stage: ChannelStage::Reserved,
            window,
            notified: None,
            completed_core_put: None,
            completed_window_put: None,
            window_alternate: false, crc_probe_trace: None,
            owner_kick: None,
            isolated_arm: None,
            isolated_init: None,
            isolated_init_idle: None,
            isolated_fe_trace: None,
            owner_fe_trace: None,
        })
    }

    pub fn stage(&self) -> ChannelStage {
        self.stage
    }

    pub fn crc_probe_trace(&self) -> Option<CrcProbeTrace> { self.crc_probe_trace }

    /// GET, FE channel state, block status and core exception sampled
    /// immediately after the first notified owner PUT.
    pub fn owner_kick(&self) -> Option<[u32; 4]> { self.owner_kick }

    pub fn isolated_arm(&self) -> Option<CoreArmReadback> { self.isolated_arm }

    pub fn isolated_init(&self) -> Option<CoreInitReadback> { self.isolated_init }

    pub fn isolated_init_idle(&self) -> Option<CoreInitReadback> { self.isolated_init_idle }

    pub fn isolated_fe_trace(&self) -> Option<FeTrace> { self.isolated_fe_trace }

    pub fn owner_fe_trace(&self) -> Option<FeTrace> { self.owner_fe_trace }

    /// # Safety
    /// The caller owns the exclusive GA104 display epoch, the three fixed
    /// handles and two coherent DMA mappings for this GPU. It must keep those
    /// mappings active until confirmed teardown/reset, including on error.
    /// Both the open common object and RM session must belong to this epoch.
    pub unsafe fn open(
        &mut self,
        s: &mut rm::Session<'_, '_>,
        m: &mut impl crate::Mmio,
        c: &mut impl crate::Clock,
        info: &rm::StaticInfo,
    ) -> Result<(), Error> {
        unsafe { self.open_count(s, m, c, info, 2) }
    }

    /// Open only C67D for an isolated notifier test. The reserved C67E page
    /// stays pinned, but no window channel is registered or allocated.
    /// # Safety
    /// The caller retains the same exclusive GPU epoch and both DMA pages.
    pub unsafe fn open_core_only(
        &mut self,
        s: &mut rm::Session<'_, '_>, m: &mut impl crate::Mmio,
        c: &mut impl crate::Clock, info: &rm::StaticInfo,
    ) -> Result<(), Error> {
        unsafe { self.open_count(s, m, c, info, 1) }
    }

    unsafe fn open_count(
        &mut self, s: &mut rm::Session<'_, '_>, m: &mut impl crate::Mmio,
        c: &mut impl crate::Clock, info: &rm::StaticInfo, count: usize,
    ) -> Result<(), Error> {
        if self.stage != ChannelStage::Reserved {
            return Err(Error::Gsp("display channel setup already attempted"));
        }
        for page in &mut self.pages {
            page.cpu.fill(0);
        }
        let mut root = [0; rm::ALLOC_HDR];
        rm::alloc_request(
            &mut root,
            rm::CLIENT,
            rm::DEVICE,
            DISPLAY_ROOT_CLASS << 16,
            DISPLAY_ROOT_CLASS,
            &[],
        );
        self.stage = ChannelStage::RootAllocation;
        let r = s.call(m, c, rm::FN_GSP_RM_ALLOC, &root)?;
        if r.len() < rm::ALLOC_HDR || r[..16] != root[..16] || rd32(r, 20) != Some(0) {
            return Err(Error::Gsp("uncorrelated GA104 display root allocation"));
        }
        let status = rd32(r, 16).unwrap();
        if status != 0 {
            return Err(Error::Rm {
                what: DISPLAY_ROOT_CLASS,
                status,
            });
        }

        for (setup, (register, allocate)) in self.setups.iter().zip([
            (ChannelStage::CoreRegistration, ChannelStage::CoreAllocation),
            (
                ChannelStage::WindowRegistration,
                ChannelStage::WindowAllocation,
            ),
        ]).take(count) {
            let mut ctl = [0; rm::CONTROL_HDR + 40];
            rm::control_request(
                &mut ctl,
                info.internal_client,
                info.internal_subdevice,
                PUSHBUFFER_CONTROL,
                &setup.pushbuffer,
            );
            self.stage = register;
            let r = s.call(m, c, rm::FN_GSP_RM_CONTROL, &ctl)?;
            if r.len() < rm::CONTROL_HDR || r[..12] != ctl[..12] {
                return Err(Error::Gsp("uncorrelated display pushbuffer registration"));
            }
            let status = rd32(r, 12).unwrap();
            if status != 0 {
                return Err(Error::Rm {
                    what: PUSHBUFFER_CONTROL,
                    status,
                });
            }
            self.stage = allocate;
            setup.check_alloc_reply(s.call(m, c, rm::FN_GSP_RM_ALLOC, &setup.alloc)?)?;
        }
        self.stage = ChannelStage::Open;
        Ok(())
    }

    /// Submit a notifier-only core UPDATE with zero interlocks. No route,
    /// head, owner, window method, or SOR operation is placed in either page.
    /// The caller retains this object and both pages after a timeout.
    /// # Safety
    /// C67D must be the sole live display channel in this fresh GPU epoch;
    /// `sync` must be the VRAM context bound to `handle` in the instance RAMHT.
    pub unsafe fn probe_core_notifier(
        &mut self, m: &mut impl crate::Mmio, c: &mut impl crate::Clock,
        sync: &crate::display_notifier::SyncPage, handle: u32, split_arm: bool,
    ) -> Result<(), Error> {
        use crate::display_notifier::{self as notifier, Record};
        if self.stage != ChannelStage::Open {
            return Err(Error::Gsp("isolated core channel is not open"));
        }
        if m.read(CORE_USER) != 0 || m.read(CORE_USER + 4) != 0 {
            return Err(Error::Gsp("isolated core channel is not fresh"));
        }
        let [arm, cursor, windows, update, disarm] = notifier::core_update(0);
        let methods = [notifier::core_context(handle)?, arm, cursor, windows, update, disarm];
        let page = &mut self.pages[0].cpu;
        page.fill(0);
        for (bytes, method) in page.chunks_exact_mut(8).zip(methods) {
            let [opcode, data] = method.packet();
            wr32(bytes, 0, opcode);
            wr32(bytes, 4, data);
        }
        // Six method/data pairs occupy 12 dwords, already 16-byte aligned.
        unsafe { sync.reset(m, Record::Core) }?;
        self.stage = ChannelStage::CommitUnconfirmed;
        if split_arm {
            // Two methods exactly fill one 16-byte display DMA block.
            advance(m, CORE_USER, 0, 4)?;
            let drained = wait_get(m, c, CORE_USER, 4);
            self.isolated_arm = Some(CoreArmReadback {
                get: user_cursor(m.read(CORE_USER + 4)),
                context: m.read(CORE_USER + 0x208),
                notifier_control: m.read(CORE_USER + 0x20c),
                fe: m.read(0x610630),
                exception: [m.read(0x611020), m.read(0x611024), m.read(0x611028)],
                notifier: unsafe { sync.core_words(m) }?,
            });
            // Keep the tail parked if the first block never drains, but
            // retain its readback so the failed fetch remains diagnosable.
            drained?;
            advance(m, CORE_USER, 4, 12)?;
        } else {
            advance(m, CORE_USER, 0, 12)?;
        }
        unsafe { wait_commit(m, c, sync, None) }?;
        wait_get(m, c, CORE_USER, 12)?;
        self.stage = ChannelStage::Completed;
        Ok(())
    }

    /// Run the core initialization methods used by the full HDMI packet, then
    /// a separate notified zero-interlock UPDATE. No owner, output, SOR,
    /// window, or scanout methods are submitted.
    /// # Safety
    /// The caller owns an exclusive fresh display epoch and keeps the VRAM
    /// sync context and DMA pages pinned through completion or reset.
    pub unsafe fn probe_core_init_notifier(
        &mut self, m: &mut impl crate::Mmio, c: &mut impl crate::Clock,
        sync: &crate::display_notifier::SyncPage, handle: u32, wait_idle: bool, trace_fe: bool,
    ) -> Result<(), Error> {
        use crate::display_notifier::{self as notifier, Record};
        if self.stage != ChannelStage::Open {
            return Err(Error::Gsp("isolated core channel is not open"));
        }
        if m.read(CORE_USER) != 0 || m.read(CORE_USER + 4) != 0 {
            return Err(Error::Gsp("isolated core channel is not fresh"));
        }
        let initial = crate::scanout::notified_core_init(handle)?;
        let [arm, cursor, windows, update, disarm] = notifier::core_update(0);
        let page = &mut self.pages[0].cpu;
        page.fill(0);
        for (bytes, method) in page.chunks_exact_mut(8).zip(initial) {
            let [opcode, data] = method.packet();
            wr32(bytes, 0, opcode);
            wr32(bytes, 4, data);
        }
        for (bytes, method) in page[52 * 4..].chunks_exact_mut(8)
            .zip([arm, cursor, windows, update, disarm]) {
            let [opcode, data] = method.packet();
            wr32(bytes, 0, opcode);
            wr32(bytes, 4, data);
        }
        unsafe { sync.reset(m, Record::Core) }?;
        self.stage = ChannelStage::CommitUnconfirmed;
        advance(m, CORE_USER, 0, 52)?;
        let drained = wait_get(m, c, CORE_USER, 52);
        self.isolated_init = Some(CoreInitReadback {
            get: user_cursor(m.read(CORE_USER + 4)),
            fe: m.read(0x610630),
            exception: [m.read(0x611020), m.read(0x611024), m.read(0x611028)],
            notifier: unsafe { sync.core_words(m) }?,
        });
        drained?;
        if wait_idle {
            // GET only proves the FE fetched the methods. On GA102 the FE
            // stage and channel-state fields distinguish an in-flight
            // context lookup from completed core initialization.
            let mut idle = false;
            for _ in 0..20_000 {
                let fe = m.read(0x610630);
                if fe & 0xff == 0 && (fe >> 16) & 0x1f == 0xb
                    && fe & (0x7 << 25) == 0 {
                    idle = true;
                    break;
                }
                c.delay_us(100);
            }
            self.isolated_init_idle = Some(CoreInitReadback {
                get: user_cursor(m.read(CORE_USER + 4)),
                fe: m.read(0x610630),
                exception: [m.read(0x611020), m.read(0x611024), m.read(0x611028)],
                notifier: unsafe { sync.core_words(m) }?,
            });
            if !idle { return Err(Error::Gsp("display core init FE idle timeout")); }
        }
        advance(m, CORE_USER, 52, 64)?;
        if trace_fe {
            let (result, trace) = unsafe { wait_commit_traced(m, c, sync, None) };
            self.isolated_fe_trace = Some(trace);
            result?;
        } else {
            unsafe { wait_commit(m, c, sync, None) }?;
        }
        wait_get(m, c, CORE_USER, 64)?;
        self.stage = ChannelStage::Completed;
        Ok(())
    }

    /// Write a one-shot scanout packet into the two freshly opened, empty
    /// channels' coherent pages. This leaves their PUT registers unchanged.
    pub fn stage_scanout(&mut self, m: &mut impl crate::Mmio, plan: &crate::scanout::ScanoutPlan)
        -> Result<crate::scanout::ScanoutPuts, Error> {
        self.stage_plan(m, plan.window, |core, window| plan.encode(core, window))
    }

    pub fn stage_hdmi(&mut self, m: &mut impl crate::Mmio, plan: &crate::scanout::ScanoutPlan,
                      route: &crate::display::ConfiguredHdmi) -> Result<crate::scanout::ScanoutPuts, Error> {
        self.stage_plan(m, plan.window, |core, window| plan.encode_hdmi(core, window, route))
    }

    pub fn stage_notified_hdmi(
        &mut self, m: &mut impl crate::Mmio, plan: &crate::scanout::ScanoutPlan,
        route: &crate::display::ConfiguredHdmi, sync: u32,
    ) -> Result<crate::scanout::ScanoutPuts, Error> {
        let puts = self.stage_plan(m, plan.window, |core, window| plan.encode_notified_hdmi(core, window, route, sync))?;
        self.notified = Some((puts, route.head, route.display, plan.mode()));
        Ok(puts)
    }

    /// Borrow only the bytes staged for the first notified HDMI commit. The
    /// caller must finish recording them before publishing either DMA PUT.
    /// This is a CPU read of the retained coherent pages, not a GPU readback.
    pub fn staged_notified_push_bytes(
        &self, puts: crate::scanout::ScanoutPuts,
    ) -> Result<(&[u8], &[u8]), Error> {
        if self.stage != ChannelStage::Staged
            || self.notified.map(|(staged, _, _, _)| staged) != Some(puts)
        {
            return Err(Error::Gsp("HDMI raw push requires the staged first commit"));
        }
        let core_len = puts.core_update as usize * 4;
        let window_len = puts.window_update as usize * 4;
        if core_len > self.pages[0].cpu.len() || window_len > self.pages[1].cpu.len() {
            return Err(Error::Gsp("HDMI raw push exceeds retained DMA page"));
        }
        Ok((&self.pages[0].cpu[..core_len], &self.pages[1].cpu[..window_len]))
    }

    fn stage_plan(&mut self, m: &mut impl crate::Mmio, window: u8,
                  encode: impl FnOnce(&mut [u8], &mut [u8]) -> Result<crate::scanout::ScanoutPuts, Error>)
        -> Result<crate::scanout::ScanoutPuts, Error> {
        if self.stage != ChannelStage::Open || self.window != window {
            return Err(Error::Gsp("scanout plan does not match a fresh display channel"));
        }
        // R535's r535_chan_user maps C67D at 0x680000 and one C67E page
        // per window. PUT and GET at offsets 0 and 4 carry the dword index in bits 11:2.
        self.require_fresh(m)?;
        let [core, window] = &mut self.pages;
        let puts = encode(core.cpu, window.cpu)?;
        self.stage = ChannelStage::Staged;
        Ok(puts)
    }

    fn require_fresh(&self, m: &mut impl crate::Mmio) -> Result<(), Error> {
        for base in [CORE_USER, self.window_user()] {
            if m.read(base) != 0 || m.read(base + 4) != 0 {
                return Err(Error::Gsp("display DMA channel has nonzero PUT or GET"));
            }
        }
        Ok(())
    }

    fn window_user(&self) -> u32 { WINDOW_USER + u32::from(self.window) * USER_PAGE_BYTES }

    /// Run the separate owner update, then the interlocked window/core pair.
    /// Success records the two channels' notifier observations. The caller
    /// still verifies the active connector and sends the AVI information.
    ///
    /// # Safety
    /// The selected GPU, pinned pages, coherent pushbuffers, bound sync and
    /// image contexts, and staged HDMI route must be from the same exclusive
    /// local display epoch. Retain all of them after any failure. The caller
    /// must arrange the link and composition state. Replacing an existing
    /// stream also requires the caller to manage its mute state.
    pub unsafe fn commit_notified_hdmi(
        &mut self, m: &mut impl crate::Mmio, c: &mut impl crate::Clock,
        sync: &crate::display_notifier::SyncPage,
    ) -> Result<crate::display::CompletedHdmi, Error> {
        unsafe { self.commit_notified_hdmi_with_trace(m, c, sync, false) }
    }

    /// As `commit_notified_hdmi`, optionally sample FE around the owner
    /// UPDATE without changing its packet or notifier completion gate.
    /// # Safety
    /// The same exclusive display epoch and pinned backing requirements apply.
    pub unsafe fn commit_notified_hdmi_with_trace(
        &mut self, m: &mut impl crate::Mmio, c: &mut impl crate::Clock,
        sync: &crate::display_notifier::SyncPage, trace_owner: bool,
    ) -> Result<crate::display::CompletedHdmi, Error> {
        use crate::display_notifier::Record;
        if self.stage != ChannelStage::Staged {
            return Err(Error::Gsp("display commit is not staged"));
        }
        let (puts, head, display, mode) = self.notified.take().ok_or(Error::Gsp("display commit has no notifier"))?;
        self.stage = ChannelStage::CommitUnconfirmed;
        self.require_fresh(m)?;
        if puts.core_init == 0 || puts.core_init >= puts.owner_update {
            return Err(Error::Gsp("missing separate display core initialization"));
        }
        advance(m, CORE_USER, 0, puts.core_init)?;
        wait_get(m, c, CORE_USER, puts.core_init)?;
        unsafe { sync.reset(m, Record::Core) }?;
        advance(m, CORE_USER, puts.core_init, puts.owner_update)?;
        let first_fe = if trace_owner { Some(m.read(0x610630)) } else { None };
        self.owner_kick = Some([user_cursor(m.read(CORE_USER + 4)), first_fe.unwrap_or_else(|| m.read(0x610630)),
                                m.read(0x611408), m.read(0x611020)]);
        if trace_owner {
            let (result, trace) = unsafe { wait_commit_traced(m, c, sync, first_fe) };
            self.owner_fe_trace = Some(trace);
            result?;
        } else {
            unsafe { wait_commit(m, c, sync, None) }?;
        }

        let window = Record::Window { id: self.window, alternate: false };
        unsafe { sync.reset(m, Record::Core) }?;
        unsafe { sync.reset(m, window) }?;
        advance(m, self.window_user(), 0, puts.window_update)?;
        advance(m, CORE_USER, puts.owner_update, puts.core_update)?;
        unsafe { wait_commit(m, c, sync, Some(window)) }?;
        self.completed_core_put = Some(puts.core_update);
        self.completed_window_put = Some(puts.window_update);
        self.stage = ChannelStage::Completed;
        Ok(crate::display::CompletedHdmi { head, display, mode })
    }

    /// Append and publish the captured R535 same-mode window-only packet.
    /// The first 37-dword publication must have completed and drained; its
    /// owned image, sync page and DMA backing remain pinned throughout.
    ///
    /// # Safety
    /// The caller holds the same exclusive display epoch and verified sink as
    /// the first commit. Retain all backing after any partial write or fault.
    pub unsafe fn commit_same_mode_second_window(
        &mut self, m: &mut impl crate::Mmio, c: &mut impl crate::Clock,
        sync: &crate::display_notifier::SyncPage,
        plan: &crate::scanout::ScanoutPlan,
        sync_handle: u32,
    ) -> Result<u32, Error> {
        unsafe { self.commit_same_mode_second_window_at(m, c, sync, plan, sync_handle, None) }
    }

    /// Same retained-channel publication, with a separately owned second
    /// image selected by SET_OFFSET_ORIGIN when supplied.
    ///
    /// # Safety
    /// The caller must retain and fully stage the second image until channel
    /// teardown/reset, including a timeout or partial publication.
    pub unsafe fn commit_same_mode_second_window_at(
        &mut self, m: &mut impl crate::Mmio, c: &mut impl crate::Clock,
        sync: &crate::display_notifier::SyncPage,
        plan: &crate::scanout::ScanoutPlan,
        sync_handle: u32, second_offset: Option<u64>,
    ) -> Result<u32, Error> {
        unsafe { self.commit_same_mode_flip(m, c, sync, plan, sync_handle, 37, second_offset) }
    }

    /// Return from the verified second image to the first, reusing its
    /// original plan and notification slot. No ring wrap or address override.
    /// # Safety
    /// Retain the original plan, channels and all backing in this epoch.
    /// Confirm the second image scanned out and the connected sink is current.
    pub unsafe fn return_to_first_window(
        &mut self, m: &mut impl crate::Mmio, c: &mut impl crate::Clock,
        sync: &crate::display_notifier::SyncPage, plan: &crate::scanout::ScanoutPlan,
        sync_handle: u32,
    ) -> Result<u32, Error> {
        unsafe { self.commit_same_mode_flip(m, c, sync, plan, sync_handle, 62, None) }
    }

    unsafe fn commit_same_mode_flip(
        &mut self, m: &mut impl crate::Mmio, c: &mut impl crate::Clock,
        sync: &crate::display_notifier::SyncPage, plan: &crate::scanout::ScanoutPlan,
        sync_handle: u32, prior_put: u32, second_offset: Option<u64>,
    ) -> Result<u32, Error> {
        if self.stage != ChannelStage::Completed || self.window != plan.window {
            return Err(Error::Gsp("same-mode window requires completed first commit"));
        }
        if self.completed_window_put != Some(prior_put) || user_cursor(m.read(self.window_user())) != prior_put {
            return Err(Error::Gsp("same-mode window has unexpected previous PUT"));
        }
        wait_get(m, c, self.window_user(), prior_put)?;
        if prior_put == 62 { self.check_window_exception(m)?; }
        if prior_put == 62 && second_offset.is_some() { return Err(Error::Gsp("invalid return image")); }
        unsafe { self.submit_ring_flip(m, c, sync, plan, sync_handle, prior_put,
            prior_put == 37, second_offset) }
    }

    /// Submit one update after the initial A to B transition. The selected
    /// notifier is independent of the ring cursor, including across a wrap.
    /// # Safety
    /// The image must be fully staged, pinned, and owned by this display epoch.
    pub unsafe fn flip_desktop(&mut self, m: &mut impl crate::Mmio, c: &mut impl crate::Clock,
        sync: &crate::display_notifier::SyncPage, plan: &crate::scanout::ScanoutPlan,
        sync_handle: u32, address: u64) -> Result<u32, Error> {
        if self.stage != ChannelStage::Completed || self.window != plan.window {
            return Err(Error::Gsp("desktop window unavailable"));
        }
        let prior = self.completed_window_put.ok_or(Error::Gsp("missing window cursor"))?;
        if user_cursor(m.read(self.window_user())) != prior {
            return Err(Error::Gsp("desktop window PUT diverged"));
        }
        wait_get(m, c, self.window_user(), prior)?;
        unsafe { self.submit_ring_flip(m, c, sync, plan, sync_handle, prior,
            !self.window_alternate, Some(address)) }
    }

    unsafe fn submit_ring_flip(&mut self, m: &mut impl crate::Mmio, c: &mut impl crate::Clock,
        sync: &crate::display_notifier::SyncPage, plan: &crate::scanout::ScanoutPlan,
        sync_handle: u32, mut prior_put: u32, alternate: bool, second_offset: Option<u64>) -> Result<u32, Error> {
        use crate::display_notifier::{Record, Status};
        self.check_window_exception(m)?;
        // v6.13 nv50_dmac_wind: PUT zero consumes a terminal JUMP zero.
        // We submit only into an entirely drained 4 KiB coherent sysmem ring.
        // Also drain the jump before writing anything at the front.
        if prior_put + 25 >= CURSOR_DWORDS - 1 {
            self.stage = ChannelStage::CommitUnconfirmed;
            let offset = prior_put as usize * 4;
            self.pages[1].cpu[offset..offset+4].copy_from_slice(&(1u32 << 29).to_le_bytes());
            publish_put(m, self.window_user(), prior_put, 0)?;
            wait_get(m, c, self.window_user(), 0)?;
            self.check_window_exception(m)?;
            prior_put = 0;
        }
        let next_put = plan.encode_ring_flip(self.pages[1].cpu, prior_put, sync_handle, alternate, second_offset)?;
        let record = Record::Window { id: self.window, alternate };
        self.stage = ChannelStage::CommitUnconfirmed;
        unsafe { sync.reset(m, record) }?;
        advance(m, self.window_user(), prior_put, next_put)?;
        for _ in 0..20_000 {
            if unsafe { sync.status(m, record) }? == Status::Begun {
                wait_get(m, c, self.window_user(), next_put)?;
                self.check_window_exception(m)?;
                self.window_alternate = alternate;
                self.completed_window_put = Some(next_put);
                self.stage = ChannelStage::Completed;
                return Ok(next_put);
            }
            c.delay_us(100);
        }
        Err(Error::Gsp("same-mode window notifier timeout"))
    }

    /// Validate the retained window FE exception receipt before or after a flip.
    pub fn check_window_exception(&self, m: &mut impl crate::Mmio) -> Result<(), Error> {
        let base = 0x611020 + (1 + u32::from(self.window)) * 12;
        if !crc_fe_clear([m.read(base), m.read(base + 4), m.read(base + 8)]) {
            return Err(Error::Gsp("return flip window FE exception"));
        }
        Ok(())
    }

    /// Submit a bounded, opt-in C67D CRC setup after the same-epoch display
    /// commit. A consumed core GET proves packet fetch, not CRC completion.
    /// The caller samples retained notifier entries across vblanks.
    /// # Safety
    /// Hold the exclusive GPU epoch and all coherent DMA, RAMHT and notifier
    /// backing through confirmed teardown, including any failed submission.
    pub unsafe fn commit_crc_probe(&mut self, m: &mut impl crate::Mmio,
        c: &mut impl crate::Clock, page: &crate::display_crc::CrcPage,
        head: u8, context: u32, source: crate::display_crc::Source) -> Result<u32, Error> {
        if self.stage != ChannelStage::Completed || !page.staged() {
            return Err(Error::Gsp("CRC probe requires completed display and staged notifier"));
        }
        let prior = self.completed_core_put.ok_or(Error::Gsp("missing completed core cursor"))?;
        if user_cursor(m.read(CORE_USER)) != prior {
            return Err(Error::Gsp("CRC probe core PUT differs from completed commit"));
        }
        wait_get(m, c, CORE_USER, prior)?;
        let exception_before = core_exception(m);
        if !crc_fe_clear(exception_before) {
            return Err(Error::Gsp("CRC core FE already faulted or unreadable"));
        }
        let control = crate::display_crc::enable_methods(head, context, source)?[1].1;
        self.crc_probe_trace = Some(CrcProbeTrace {
            context, control,
            cursor_before: [m.read(CORE_USER), m.read(CORE_USER + 4)],
            cursor_after: [m.read(CORE_USER), m.read(CORE_USER + 4)],
            exception_before, exception_after: exception_before,
        });
        let next = crate::display_crc::append_core_probe(self.pages[0].cpu,
            prior, head, context, source)?;
        self.stage = ChannelStage::CommitUnconfirmed;
        let advanced = advance(m, CORE_USER, prior, next);
        if let Some(trace) = self.crc_probe_trace.as_mut() {
            trace.cursor_after = [m.read(CORE_USER), m.read(CORE_USER + 4)];
            trace.exception_after = core_exception(m);
        }
        advanced?;
        let drained = wait_get(m, c, CORE_USER, next);
        let exception_after = core_exception(m);
        if let Some(trace) = self.crc_probe_trace.as_mut() {
            trace.cursor_after = [m.read(CORE_USER), m.read(CORE_USER + 4)];
            trace.exception_after = exception_after;
        }
        drained?;
        if !crc_fe_clear(exception_after) {
            return Err(Error::Gsp("CRC core update reported FE exception"));
        }
        self.completed_core_put = Some(next);
        self.stage = ChannelStage::Completed;
        Ok(next)
    }

    /// Stop a qualified CRC probe before waiting for more desktop damage.
    /// # Safety
    /// Retain the same exclusive epoch, core pushbuffer and CRC allocation
    /// through a successful stop or a parked fault.
    pub unsafe fn stop_crc_probe(&mut self, m: &mut impl crate::Mmio, c: &mut impl crate::Clock,
        page: &crate::display_crc::CrcPage, head: u8) -> Result<u32, Error> {
        if self.stage != ChannelStage::Completed || self.crc_probe_trace.is_none() {
            return Err(Error::Gsp("CRC stop requires an active probe"));
        }
        let prior = self.completed_core_put.ok_or(Error::Gsp("missing CRC stop cursor"))?;
        if user_cursor(m.read(CORE_USER)) != prior || !crc_fe_clear(core_exception(m))
            || unsafe { page.status_word(m) }? & 0x7f != 0 {
            return Err(Error::Gsp("CRC stop precondition failed"));
        }
        wait_get(m, c, CORE_USER, prior)?;
        let next = crate::display_crc::append_stop(self.pages[0].cpu, prior, head)?;
        self.stage = ChannelStage::CommitUnconfirmed;
        advance(m, CORE_USER, prior, next)?;
        wait_get(m, c, CORE_USER, next)?;
        // nv50_crc_wait_ctx_finished allows 50 ms for the detached context.
        for _ in 0..500 {
            let header = unsafe { page.status_word(m) }?;
            if header & 0x7e != 0 || !crc_fe_clear(core_exception(m)) {
                return Err(Error::Gsp("CRC stop overflow or core exception"));
            }
            if header & 1 != 0 {
                self.completed_core_put = Some(next);
                self.stage = ChannelStage::Completed;
                return Ok(next);
            }
            c.delay_us(100);
        }
        Err(Error::Gsp("CRC stop notifier timeout"))
    }

}

/// GA102 dev_display_withoffset: EXCEPT bits 11:0 are the last method offset,
/// bits 14:12 are REASON; EXCEPTERR bits 23:0 are the error code. The valid
/// `[0x83, 0, 0]` baseline has reason zero. Method-offset changes are normal.
fn crc_fe_clear(raw: [u32; 3]) -> bool {
    !raw.contains(&u32::MAX) && ((raw[0] >> 12) & 0x7) == 0
        && (raw[2] & 0x00ff_ffff) == 0
}

fn core_exception(m: &mut impl crate::Mmio) -> [u32; 3] {
    [m.read(0x611020), m.read(0x611024), m.read(0x611028)]
}

#[cfg(test)]
mod crc_exception_tests {
    use super::crc_fe_clear;

    #[test]
    fn method_offset_may_change_without_fe_fault() {
        assert!(crc_fe_clear([0x83, 0, 0]));
        assert!(crc_fe_clear([0x184, 0, 0]));
        assert!(!crc_fe_clear([0x4184, 0, 0])); // INVALID_ARG reason 4
        assert!(!crc_fe_clear([0x83, 0, 1]));
        assert!(!crc_fe_clear([u32::MAX, 0, 0]));
    }
}

/// Sample FE at the first core PUT and each existing notifier poll. Retain
/// the summary even if the notifier or PRAMIN read fails.
unsafe fn wait_commit_traced(
    m: &mut impl crate::Mmio, c: &mut impl crate::Clock,
    sync: &crate::display_notifier::SyncPage, first_fe: Option<u32>,
) -> (Result<(), Error>, FeTrace) {
    use crate::display_notifier::{Record, Status};
    let mut trace = FeTrace::default();
    if let Some(fe) = first_fe { trace.observe(fe); }
    for _ in 0..256 { trace.observe(m.read(0x610630)); }
    let mut result = Err(Error::Gsp("display notifier timeout"));
    for _ in 0..20_000 {
        trace.observe(m.read(0x610630));
        match unsafe { sync.status(m, Record::Core) } {
            Ok(Status::Finished) => { result = Ok(()); break; }
            Ok(_) => {},
            Err(error) => { result = Err(error); break; }
        }
        c.delay_us(100);
    }
    trace.get = user_cursor(m.read(CORE_USER + 4));
    trace.exception = [m.read(0x611020), m.read(0x611024), m.read(0x611028)];
    trace.event_error = m.read(0x611848);
    (result, trace)
}

fn wait_get(m: &mut impl crate::Mmio, c: &mut impl crate::Clock, base: u32, target: u32) -> Result<(), Error> {
    for _ in 0..20_000 {
        let get = m.read(base + 4);
        if get != u32::MAX && user_cursor(get) == target { return Ok(()); }
        c.delay_us(100);
    }
    Err(Error::Gsp("display DMA initialization GET timeout"))
}

fn advance(m: &mut impl crate::Mmio, base: u32, from: u32, to: u32) -> Result<(), Error> {
    if to <= from { return Err(Error::Gsp("display DMA cursor did not advance")); }
    publish_put(m, base, from, to)
}

fn publish_put(m: &mut impl crate::Mmio, base: u32, from: u32, to: u32) -> Result<(), Error> {
    let current = m.read(base);
    if to >= CURSOR_DWORDS || current == u32::MAX || user_cursor(current) != from {
        return Err(Error::Gsp("unexpected display DMA PUT before submission"));
    }
    // The registered pushbuffer is coherent sysmem. Finish its CPU writes
    // before publishing its new range to the display channel.
    fence(Ordering::SeqCst);
    m.write(base, to << CURSOR_SHIFT);
    let put = m.read(base);
    if put == u32::MAX || user_cursor(put) != to {
        return Err(Error::Gsp("display DMA PUT readback mismatch"));
    }
    Ok(())
}

unsafe fn wait_commit(
    m: &mut impl crate::Mmio, c: &mut impl crate::Clock, sync: &crate::display_notifier::SyncPage,
    window: Option<crate::display_notifier::Record>,
) -> Result<(), Error> {
    use crate::display_notifier::{Record, Status};
    for _ in 0..20_000 {
        let core_finished = unsafe { sync.status(m, Record::Core) }? == Status::Finished;
        let window_started = match window {
            Some(record) => unsafe { sync.status(m, record) }? == Status::Begun,
            None => true,
        };
        if core_finished && window_started { return Ok(()); }
        c.delay_us(100);
    }
    Err(Error::Gsp("display notifier timeout"))
}

#[cfg(test)]
mod return_flip_tests {
    use super::*;
    use crate::{display_notifier::SyncPage, layout::Range, scanout, Clock, Dma, Mmio};
    extern crate alloc;
    use self::alloc::boxed::Box;

    struct FlipMmio {
        put: u32,
        writes: u32,
        selector: u32,
        core_put: u32,
        crc_status: u32,
        crc_on_stop: u32,
        record: u32,
        notifier: u32,
        next_status: u32,
    }

    impl Mmio for FlipMmio {
        fn read(&mut self, addr: u32) -> u32 {
            match addr {
                0x690000 | 0x690004 => self.put << 2,
                0x680000 | 0x680004 => self.core_put << 2,
                0x700000 => self.crc_status,
                0x1700 => self.selector,
                address if address == self.record => self.notifier,
                _ => 0,
            }
        }
        fn write(&mut self, addr: u32, value: u32) {
            match addr {
                CORE_USER => {
                    self.core_put = user_cursor(value);
                    self.crc_status = self.crc_on_stop;
                }
                WINDOW_USER => {
                    self.put = user_cursor(value);
                    self.writes += 1;
                    self.notifier = self.next_status;
                }
                0x1700 => self.selector = value,
                address @ (0x700060 | 0x700070) => { self.record = address; self.notifier = value; }
                _ => (),
            }
        }
    }

    struct TestClock;
    impl Clock for TestClock { fn delay_us(&mut self, _: u32) {} }

    #[test]
    fn return_requires_completed_second_cursor_and_cannot_replay() {
        let mut edid = sex_kms::edid::Edid { digital: true, ..Default::default() };
        edid.modes.push(scanout::HdmiMode::P1080p60.timing());
        let plan = scanout::plan_1080p60(&edid, 0, 0, 1, 1, scanout::LinearImage {
            context: 0xfb00_0000, offset: 0x220_0000,
            allocation_bytes: 0x7f_0000, pitch_bytes: 7680,
        }).unwrap();
        let sync = SyncPage::new(Range { addr: 0x200_0000, size: 4096 });
        for notify in [1 << 30, 2 << 30, 0] {
            let pages = [0x8000, 0x9000].map(|bus| Dma::new(Box::leak(Box::new([0; 4096])), bus));
            let setups = [(Channel::Core, 0x8000), (Channel::Window(0), 0x9000)].map(|(ch, bus)|
                fresh_coherent_channel(ch, 1, rm::CLIENT, DISPLAY_ROOT_CLASS << 16, bus).unwrap());
            let mut channels = DisplayChannels {
                pages, setups, stage: ChannelStage::Completed, window: 0, notified: None,
                completed_core_put: Some(124), completed_window_put: Some(37),
                window_alternate: false, crc_probe_trace: None, owner_kick: None, isolated_arm: None, isolated_init: None,
                isolated_init_idle: None, isolated_fe_trace: None, owner_fe_trace: None,
            };
            let mut mmio = FlipMmio { put: 62, writes: 0, selector: 0,
                core_put: 124, crc_status: 0, crc_on_stop: 0,
                record: 0x700060, notifier: 1 << 30, next_status: notify };
            let publish = |ch: &mut DisplayChannels, m: &mut FlipMmio| unsafe {
                ch.return_to_first_window(m, &mut TestClock, &sync, &plan, 0xf000_0000)
            };
            // External MMIO progress alone does not establish our last flip.
            assert!(publish(&mut channels, &mut mmio).is_err());
            assert_eq!((mmio.writes, mmio.notifier), (0, 1 << 30));
            channels.completed_window_put = Some(62);
            let result = publish(&mut channels, &mut mmio);
            if notify != 1 << 30 {
                assert!(result.is_err());
                assert_eq!(channels.stage(), ChannelStage::CommitUnconfirmed);
                assert_eq!(channels.completed_window_put, Some(62));
            } else {
                assert_eq!(result, Ok(87));
                assert_eq!(channels.stage(), ChannelStage::Completed);
                assert_eq!(channels.completed_window_put, Some(87));
            }
            assert!(publish(&mut channels, &mut mmio).is_err());
            assert_eq!(mmio.writes, 1);
            assert_eq!(mmio.put, 87);
            if notify == 1 << 30 {
                let mut wraps = 0;
                for index in 0..85 {
                    let prior = mmio.put;
                    let address = if index % 2 == 0 { 0x4200000 } else { 0x2200000 };
                    let put = unsafe { channels.flip_desktop(&mut mmio, &mut TestClock,
                        &sync, &plan, 0xf0000000, address) }.unwrap();
                    assert_eq!(mmio.record, if index % 2 == 0 { 0x700070 } else { 0x700060 });
                    if put < prior {
                        assert_eq!(put, 25);
                        let offset = prior as usize * 4;
                        assert_eq!(channels.pages[1].cpu[offset..offset+4], (1u32 << 29).to_le_bytes());
                        wraps += 1;
                    } else {
                        assert_eq!(put, prior + 25);
                    }
                }
                assert_eq!(wraps, 2);
                let mut page = crate::display_crc::CrcPage::new(Range { addr: 0x2000000, size: 65536 });
                page.mark_staged();
                for header in [0, 5, 1] {
                    channels.stage = ChannelStage::Completed;
                    channels.crc_probe_trace = Some(CrcProbeTrace { context: 1, control: 1,
                        cursor_before: [0; 2], cursor_after: [0; 2],
                        exception_before: [0; 3], exception_after: [0; 3] });
                    mmio.core_put = 124;
                    mmio.crc_status = 0;
                    mmio.crc_on_stop = header;
                    let result = unsafe { channels.stop_crc_probe(&mut mmio, &mut TestClock, &page, 0) };
                    assert_eq!(mmio.core_put, 134);
                    let words: [u32; 10] = core::array::from_fn(|index|
                        crate::rd32(channels.pages[0].cpu, (124 + index) * 4).unwrap());
                    assert_eq!(words, [0x42184, 0, 0x42180, 0, 0x40218, 0, 0x4021c, 0, 0x40200, 1]);
                    if header == 1 {
                        assert_eq!(result, Ok(134));
                    } else {
                        assert!(result.is_err());
                        assert_eq!(channels.stage, ChannelStage::CommitUnconfirmed);
                        assert!(unsafe { channels.flip_desktop(&mut mmio, &mut TestClock,
                            &sync, &plan, 0xf0000000, 0x2200000) }.is_err());
                    }
                }
            }
        }
    }
}
