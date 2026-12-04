// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Prepare one initial GA104 HDMI diagnostic image under an existing owner.

extern crate alloc;

use alloc::vec::Vec;
use sex_kms::edid::Edid;

use crate::{
    boot::Report,
    copy_vm::PAGE_BYTES,
    dcb::{DigitalPath, DigitalTopology},
    display::{ConfiguredHdmi, Connector, DfpInfo, OutputResource, TmdsAssignment},
    display_dma::{ChannelStage, DisplayChannels},
    display_vram::{qualify_boot_copy_pool, DisplayVram, FirmwareVramExclusions},
    hdmi::SinkCaps,
    head_state::HeadModes,
    layout::Range,
    rm::{Session, StaticInfo},
    scanout::{self, HdmiMode, ScanoutPlan, ScanoutPuts},
    Clock, Dma, Error, Mmio,
};

/// Reads a temporary RM display-common object without registering hardware
/// instance memory. Keep one inventory state per exclusive RM session.
#[derive(Default)]
pub struct HdmiInventory {
    stopped: bool,
}

/// Correlated connector and connection state, available before any EDID read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HdmiConnection {
    pub display_id: u32,
    pub connector: Connector,
    pub link: TmdsLink,
    pub connected: bool,
}

#[derive(Debug)]
pub struct HdmiMonitor {
    pub display_id: u32,
    pub connector: Connector,
    pub edid: Edid,
    /// Identity of two matching, complete GET_EDID_V2 replies.
    pub edid_bytes: usize,
    pub edid_fingerprint: u64,
    /// First base-block bytes used to correlate a raw DDC port read with this
    /// exact RM display inventory. Includes vendor/product/serial identity.
    pub edid_prefix: [u8; 16],
    pub dfp: DfpInfo,
    pub mode: Option<HdmiMode>,
}

impl HdmiInventory {
    /// Call on the service's open RM device while this session owns the
    /// display-common handle. RM detects the sink on the matched HDMI path.
    /// RM refusal or uncertain cleanup stops this inventory for the epoch.
    pub fn probe(
        &mut self,
        s: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
        path: DigitalPath,
        observe: impl FnOnce(HdmiConnection),
    ) -> Result<Option<HdmiMonitor>, Error> {
        if !path.is_hdmi_tmds() {
            return Ok(None);
        }
        if self.stopped {
            return Err(Error::Gsp("HDMI inventory stopped for this RM session"));
        }

        self.stopped = true;
        s.open_display_common(m, c)?;
        let result = Self::monitor(s, m, c, path, observe);
        s.close_display_common(m, c)?;
        self.stopped = false;
        result
    }

    fn monitor(
        s: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
        path: DigitalPath,
        observe: impl FnOnce(HdmiConnection),
    ) -> Result<Option<HdmiMonitor>, Error> {
        let mut remaining = s.supported_display_mask(m, c)?;
        let mut matched = None;
        while remaining != 0 {
            let id = 1 << remaining.trailing_zeros();
            remaining &= !id;
            let Some((link, connector)) = correlate_output(s, m, c, path, id)? else {
                continue;
            };
            if matched.replace((id, link, connector)).is_some() {
                return Err(Error::Gsp("ambiguous RM display for HDMI path"));
            }
        }
        let (display_id, link, connector) =
            matched.ok_or(Error::Gsp("no RM display matches HDMI path"))?;
        let connected = s.display_connected(m, c, display_id)?;
        observe(HdmiConnection { display_id, connector, link, connected });
        if !connected {
            return Ok(None);
        }
        // Nouveau R535 probes DFP capabilities after GET_CONNECT_STATE and
        // obtains EDID separately via its TMDS output.
        let dfp = s.dfp_info(m, c, display_id)?;
        let snapshot = s.stable_tmds_edid(m, c, display_id)?
            .ok_or(Error::Gsp("HDMI monitor disconnected during EDID read"))?;
        validate_hdmi_edid(&snapshot.edid)?;
        let mode = scanout::select_hdmi_mode(&snapshot.edid).ok();
        let edid_prefix = snapshot.raw[..16].try_into()
            .map_err(|_| Error::Gsp("short HDMI EDID identity"))?;
        Ok(Some(HdmiMonitor {
            display_id,
            connector,
            edid: snapshot.edid,
            edid_bytes: snapshot.bytes,
            edid_fingerprint: snapshot.fingerprint,
            edid_prefix,
            dfp,
            mode,
        }))
    }
}

fn correlate_output(
    s: &mut Session<'_, '_>,
    m: &mut impl Mmio,
    c: &mut impl Clock,
    path: DigitalPath,
    id: u32,
) -> Result<Option<(TmdsLink, Connector)>, Error> {
    let output = s.output_resource(m, c, id)?;
    if output.dcb_index != u32::from(path.dcb_index) {
        return Ok(None);
    }
    let link = TmdsLink::hdmi(output)?;
    let data = s.connector_data(m, c, id)?;
    let mut matches = data.entries().iter().copied().filter(|entry| {
        entry.index == u32::from(path.connector_index)
            && entry.kind == u32::from(path.connector_type)
    });
    let Some(connector) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() {
        return Err(Error::Gsp("ambiguous RM HDMI connector data"));
    }
    Ok(Some((link, connector)))
}

fn current_hdmi_edid(
    s: &mut Session<'_, '_>,
    m: &mut impl Mmio,
    c: &mut impl Clock,
    id: u32,
) -> Result<Option<Edid>, Error> {
    let snapshot = s.stable_tmds_edid(m, c, id)?;
    if let Some(snapshot) = snapshot {
        validate_hdmi_edid(&snapshot.edid)?;
        return Ok(Some(snapshot.edid));
    }
    Ok(None)
}

fn validate_hdmi_edid(edid: &Edid) -> Result<(), Error> {
    if !edid.hdmi || edid.bad_extensions != 0 {
        return Err(Error::Gsp("HDMI diagnostic requires a valid HDMI EDID"));
    }
    Ok(())
}

/// The caller selects the connector and supplies inventory from the same boot.
pub struct HdmiDiagnostic<'a> {
    pub path: DigitalPath,
    pub connector: Connector,
    pub display_id: u32,
    pub head: u8,
    pub window: u8,
    pub present_heads: u8,
    pub present_windows: u32,
    pub boot_report: &'a Report,
    pub live_vram: &'a [Range],
    /// Select the bounded single-image 4K30 pattern instead of automatic mode selection.
    pub plain_tmds_4k30: bool,
    /// Explicit RGB888 594 MHz trial. The caller must configure SCDC on the
    /// EDID-matched sink and verify its readback before configuring the SOR.
    pub high_tmds_4k60: bool,
    pub image_handle: u32,
    pub sync_handle: u32,
    /// One exact Linux-oracle instance placement for an opt-in diagnostic.
    pub instance_override: Option<u64>,
    /// Source-observed initial image placement for a bounded x17 comparator.
    pub scanout_override: Option<u64>,
    /// Second image for the ONN same-mode, offset-changing publication.
    pub second_scanout_override: Option<u64>,
    /// Compare a native GA104 BAR0 flush after staging the R535 RAMHT.
    pub native_bar_flush: bool,
}

/// Verified image and RAMHT bindings, with reserved C67D/C67E DMA pages.
/// The caller retains the original display owner and DMA mappings.
pub struct PreparedHdmi {
    pub plan: ScanoutPlan,
    pub channels: DisplayChannels,
    /// Final readable status from the native BAR0 flush comparator, when requested.
    pub native_bar_flush_status: Option<u32>,
    #[cfg(feature = "diag-r535-identity-luts")]
    pub identity_lut_addresses: [u64; 2],
    display_id: u32,
    path: DigitalPath,
    link: TmdsLink,
    head: u8,
    present_heads: u8,
    mode: HdmiMode,
    sync_handle: u32,
    sync_extent: Range,
}

/// RM route and advancing raster observed after a GA104 HDMI commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HdmiSourceState {
    pub display_id: u32,
    pub head: u8,
    pub sor: u8,
    pub link: TmdsLink,
    pub mode: HdmiMode,
    pub scanlines: [u32; 2],
}

/// The logical TMDS link comes from the selected output's R535 protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TmdsLink {
    A = 1,
    B = 2,
}

impl TmdsLink {
    fn hdmi(output: OutputResource) -> Result<Self, Error> {
        // R535 OR_GET_INFO enumerates SOR type 2 and TMDS protocols 1/2/5.
        // Nouveau uses link A for HDMI even when the path offers dual TMDS.
        match (output.resource_type, output.protocol) {
            (2, 1 | 5) => Ok(Self::A),
            (2, 2) => Ok(Self::B),
            _ => Err(Error::Gsp("HDMI diagnostic output is not SOR TMDS")),
        }
    }
}

/// Correlated RM assignment under the caller's still-exclusive display owner.
/// A hardware route and an active sink are only established by later steps.
pub struct AcquiredHdmi {
    assignment: TmdsAssignment,
    link: TmdsLink,
    head: u8,
    present_heads: u8,
    mode: HdmiMode,
}

impl AcquiredHdmi {
    pub fn sor(&self) -> u8 {
        self.assignment.sor()
    }

    pub fn link(&self) -> TmdsLink {
        self.link
    }

    /// # Safety
    /// Retain the same exclusive owner and RM epoch. Supply capabilities from
    /// this sink and complete any required sink-side SCDC setup. Keep the
    /// assignment and its owner pinned even if RM returns an error.
    pub unsafe fn configure(
        &mut self,
        session: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
        caps: SinkCaps,
    ) -> Result<ConfiguredHdmi, Error> {
        unsafe {
            self.assignment.configure_hdmi(
                session,
                m,
                c,
                self.link as u8,
                self.head,
                self.present_heads,
                caps,
                self.mode,
            )
        }
    }
}

impl PreparedHdmi {
    /// Exercise only the C67D notifier path before any SOR or scanout work.
    /// # Safety
    /// Keep this prepared owner and both BOOT-mapped DMA pages alive after
    /// success or timeout until a confirmed GPU teardown or reset.
    pub unsafe fn probe_isolated_core_notifier(
        &mut self, owner: &DisplayVram, session: &mut Session<'_, '_>,
        m: &mut impl Mmio, c: &mut impl Clock, info: &StaticInfo, split_arm: bool,
    ) -> Result<(), Error> {
        let sync = owner.sync_page()
            .filter(|sync| sync.extent() == self.sync_extent)
            .ok_or(Error::Gsp("isolated notifier sync context does not match owner"))?;
        unsafe { self.channels.open_core_only(session, m, c, info) }?;
        unsafe { self.channels.probe_core_notifier(m, c, sync, self.sync_handle, split_arm) }
    }

    /// Test the full Nouveau-style core initialization before an isolated
    /// notifier-only UPDATE, without acquiring or configuring a route.
    /// # Safety
    /// Keep the prepared owner and both DMA pages pinned until a confirmed
    /// GPU teardown or reset, including after any timeout.
    pub unsafe fn probe_core_init_notifier(
        &mut self, owner: &DisplayVram, session: &mut Session<'_, '_>,
        m: &mut impl Mmio, c: &mut impl Clock, info: &StaticInfo, wait_idle: bool, trace_fe: bool,
    ) -> Result<(), Error> {
        let sync = owner.sync_page()
            .filter(|sync| sync.extent() == self.sync_extent)
            .ok_or(Error::Gsp("isolated notifier sync context does not match owner"))?;
        unsafe { self.channels.open_core_only(session, m, c, info) }?;
        unsafe { self.channels.probe_core_init_notifier(m, c, sync, self.sync_handle, wait_idle, trace_fe) }
    }

    /// Open the reserved channel pair, configure the acquired HDMI route, and
    /// write the notified scanout packets into their coherent pushbuffers.
    ///
    /// # Safety
    /// Keep this prepared display and acquisition in the same exclusive
    /// epoch, with the original VRAM and DMA mappings pinned. Use current
    /// sink capabilities and finish any required sink-side SCDC setup before
    /// calling. Retain both objects if opening or staging fails.
    pub unsafe fn stage_acquired(
        &mut self,
        acquired: &mut AcquiredHdmi,
        session: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
        info: &StaticInfo,
        caps: SinkCaps,
    ) -> Result<ScanoutPuts, Error> {
        if self.channels.stage() != ChannelStage::Reserved {
            return Err(Error::Gsp(
                "HDMI diagnostic channels are no longer reserved",
            ));
        }
        self.check_acquired(acquired)?;

        // R535 registers each DMA pushbuffer before allocating its channel.
        unsafe { self.channels.open(session, m, c, info) }?;
        let route = unsafe { acquired.configure(session, m, c, caps) }?;
        self.channels
            .stage_notified_hdmi(m, &self.plan, &route, self.sync_handle)
    }

    fn check_acquired(&self, acquired: &AcquiredHdmi) -> Result<(), Error> {
        if acquired.assignment.display_id() != self.display_id
            || acquired.link != self.link
            || acquired.head != self.head
            || acquired.present_heads != self.present_heads
            || acquired.mode != self.mode
            || self.plan.mode() != self.mode
        {
            return Err(Error::Gsp(
                "HDMI acquisition does not match prepared scanout",
            ));
        }

        Ok(())
    }

    /// Correlate the committed output with RM's active route and saved SOR
    /// map, then require an advancing RM scanline. The GA102 GSP display
    /// path does not use the native GV100 SOR armed-bank readback.
    /// These sequential observations do not measure the line clock or the
    /// sink's electrical lock; visible output is a separate physical gate.
    pub fn qualify_source(
        &self,
        acquired: &AcquiredHdmi,
        topology: &DigitalTopology,
        heads: &HeadModes,
        session: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
    ) -> Result<HdmiSourceState, Error> {
        self.check_acquired(acquired)?;
        if self.channels.stage() != ChannelStage::Completed || heads.present != self.present_heads {
            return Err(Error::Gsp("HDMI source has no completed scanout"));
        }
        if topology.dcb_version != 0x41
            || !topology.paths.contains(&self.path)
            || !self.path.assignment_mask.is_power_of_two()
            || self.path.assignment_mask & !0xf != 0
            || !matches!(self.path.link_mask, 1 | 2)
            || (self.path.assignment_mask == 8 && self.path.link_mask == 2)
        {
            return Err(Error::Gsp("HDMI source has no unique DCB 4.1 path"));
        }
        let sor = acquired.sor();
        if heads.sor_inventory(m)? & (1 << sor) == 0 {
            return Err(Error::Gsp("RM HDMI SOR is absent from hardware inventory"));
        }
        let routes = session.active_outputs(m, c, heads.present)?;
        let route = routes[usize::from(self.head)]
            .ok_or(Error::Gsp("RM HDMI route is not active on target head"))?;
        if route.display != self.display_id
            || route.resource.resource_type != 2
            || route.resource.index != u32::from(sor)
            || route.resource.dcb_index != u32::from(self.path.dcb_index)
            || TmdsLink::hdmi(route.resource)? != self.link
        {
            return Err(Error::Gsp("RM HDMI route does not match scanout"));
        }
        let saved = session.saved_sor_map(m, c)?;
        if saved.panel_reserved & (1 << sor) != 0
            || saved.entries[usize::from(sor)] != (self.display_id, 1)
        {
            return Err(Error::Gsp("RM HDMI SOR map does not match scanout"));
        }

        let timing = self.mode.timing();
        let first = session.active_scanline(m, c, self.head, self.display_id)?;
        c.delay_us(100);
        let second = session.active_scanline(m, c, self.head, self.display_id)?;
        let (Some(first), Some(second)) = (first, second) else {
            return Err(Error::Gsp("HDMI source has no active raster"));
        };
        let scanlines = [first.line, second.line];
        if first.line == second.line
            || scanlines
                .iter()
                .any(|&line| line >= u32::from(timing.vtotal))
        {
            return Err(Error::Gsp(
                "HDMI source scanline did not advance within raster",
            ));
        }
        Ok(HdmiSourceState {
            display_id: self.display_id,
            head: self.head,
            sor,
            link: self.link,
            mode: self.mode,
            scanlines,
        })
    }

    /// Publish the separate core owner update, then the interlocked window
    /// and core updates. Verify the active RM display before submitting AVI.
    ///
    /// # Safety
    /// Retain the original exclusive display owner, pushbuffers, route and
    /// mappings. This is the first video-only mode on the isolated route.
    /// Arrange its link and color state, leave audio disabled, and supply
    /// capabilities from this sink. Keep everything pinned after an error
    /// until verified teardown/reset. Never replay a commit.
    pub unsafe fn publish_staged(
        &mut self,
        owner: &DisplayVram,
        session: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
        rgb_quant_selectable: bool,
        hdmi2_sink: bool,
    ) -> Result<(), Error> {
        unsafe { self.publish_staged_observed(owner, session, m, c,
            rgb_quant_selectable, hdmi2_sink, false) }
    }

    /// As `publish_staged`, optionally capture FE transitions for only the
    /// first owner UPDATE. Submission and notifier gates are identical.
    /// # Safety
    /// The same exclusive route and pinned-backing requirements apply.
    pub unsafe fn publish_staged_observed(
        &mut self,
        owner: &DisplayVram,
        session: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
        rgb_quant_selectable: bool,
        hdmi2_sink: bool,
        trace_owner: bool,
    ) -> Result<(), Error> {
        let sync = owner
            .sync_page()
            .filter(|sync| sync.extent() == self.sync_extent)
            .ok_or(Error::Gsp("HDMI diagnostic sync page does not match owner"))?;
        let completed = unsafe { self.channels.commit_notified_hdmi_with_trace(m, c, sync, trace_owner) }?;
        unsafe { completed.send_avi(session, m, c, rgb_quant_selectable, hdmi2_sink) }?;
        #[cfg(feature = "diag-hdmi-gcp-unmute")]
        unsafe { completed.send_gcp_unmute(session, m, c) }?;
        Ok(())
    }

    /// Apply the R535 SOR allocation used by Nouveau for a first video mode.
    /// Refuse an active target head or a display active on another head.
    /// Protect unavailable, caller-held and RM-reserved SORs.
    ///
    /// # Safety
    /// Retain the exclusive, quiescent epoch from prepare, including the
    /// original display owner and mappings. Supply this epoch's verified
    /// GA104 head inventory and every other held or reserved SOR in
    /// `excluded`. The connector and sink must remain stable. R535 provides no
    /// matching release RPC in Nouveau. Keep the owner pinned after any
    /// assignment attempt, including errors.
    pub unsafe fn acquire_tmds(
        &self,
        owner: &mut DisplayVram,
        session: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
        heads: &HeadModes,
        excluded: u8,
    ) -> Result<AcquiredHdmi, Error> {
        if heads.present != self.present_heads || excluded & !0xf != 0 {
            return Err(Error::Gsp("invalid HDMI diagnostic SOR inventory"));
        }
        // GA102's GSP display vtable has no native gv100_sor_state hook.
        // Its 0x688300 words can be stale/uninterpretable even with no RM
        // route. Use the verified hardware presence mask and RM's own active
        // and saved SOR state when acquiring this external output.
        let present_sors = heads.sor_inventory(m)?;
        // GET_ACTIVE with the client filter clear includes firmware routes.
        // First video enable has no prior stream to mute or replace.
        let mut unavailable = excluded | (!present_sors & 0xf);
        let outputs = session.active_outputs(m, c, heads.present)?;
        for (head, output) in outputs.iter().enumerate() {
            let Some(output) = output else { continue };
            if head == self.head as usize || output.display == self.display_id {
                return Err(Error::Gsp("HDMI target head or display is already active"));
            }
            let resource = output.resource;
            if resource.resource_type != 2 || resource.index >= 4 || present_sors & (1 << resource.index) == 0 {
                return Err(Error::Gsp("cannot exclude RM's active output resource"));
            }
            unavailable |= 1 << resource.index;
        }
        let saved = session.saved_sor_map(m, c)?;
        unavailable |= saved.panel_reserved;
        for (id, &(display_mask, _)) in saved.entries.iter().enumerate() {
            if display_mask & !self.display_id != 0 {
                unavailable |= 1 << id;
            }
        }
        if unavailable == 0xf {
            return Err(Error::Gsp("no free HDMI diagnostic SOR"));
        }

        let assignment = unsafe { owner.assign_tmds(session, m, c, self.display_id, unavailable) }?;
        Ok(AcquiredHdmi {
            assignment,
            link: self.link,
            head: self.head,
            present_heads: self.present_heads,
            mode: self.mode,
        })
    }
}

impl HdmiDiagnostic<'_> {
    /// Register the display instance, correlate the selected output with RM,
    /// read its live EDID, and stage color bars and channel reservations.
    /// Channel opening and physical SOR acquisition are subsequent operations.
    ///
    /// # Safety
    /// The owner has exclusive control of a fresh GA104 display epoch,
    /// serialized VRAM/PRAMIN access, and an already open RM device on this
    /// GPU. Use the boot report, DCB path, RM connector and complete live
    /// VRAM inventory from the same epoch. The aperture must target local VRAM. The two coherent DMA pages must be pinned and
    /// mapped to this GPU. Keep the owner and mappings through verified
    /// teardown/reset, including after any failure.
    pub unsafe fn prepare(
        &self,
        owner: &mut DisplayVram,
        session: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
        info: &StaticInfo,
        scratch: &mut [u8; PAGE_BYTES],
        core_page: Dma<'static>,
        window_page: Dma<'static>,
    ) -> Result<PreparedHdmi, Error> {
        unsafe { self.prepare_with_image(owner, session, m, c, info, scratch, core_page,
            window_page, |owner, m, _, scratch, _| {
                owner.stage_scanout_test_pattern(m, scratch)?;
                if self.second_scanout_override.is_some() {
                    owner.stage_second_scanout_test_pattern(m, scratch)?;
                    owner.require_complete_second_scanout()?;
                }
                Ok(())
            }) }
    }

    /// Same fresh-epoch preparation, with one caller-supplied unpublished
    /// scanout source. The callback must return only after a complete image is
    /// staged; no RAMHT or display channel exists when it runs.
    ///
    /// # Safety
    /// The caller meets `prepare`'s ownership requirements and ensures the
    /// callback writes only the owner-reserved scanout through the held PRAMIN
    /// aperture. A callback error retains all allocations for epoch teardown.
    pub unsafe fn prepare_with_image<M: Mmio, C: Clock>(
        &self,
        owner: &mut DisplayVram,
        session: &mut Session<'_, '_>,
        m: &mut M,
        c: &mut C,
        info: &StaticInfo,
        scratch: &mut [u8; PAGE_BYTES],
        core_page: Dma<'static>,
        window_page: Dma<'static>,
        stage: impl FnOnce(&mut DisplayVram, &mut M, &mut C, &mut [u8; PAGE_BYTES], HdmiMode) -> Result<(), Error>,
    ) -> Result<PreparedHdmi, Error> {
        scanout::validate_head_window(
            self.head,
            self.window,
            self.present_heads,
            self.present_windows,
        )?;
        if !self.display_id.is_power_of_two()
            || !self.path.is_hdmi_tmds()
            || self.path.possible_heads & (1 << self.head) == 0
        {
            return Err(Error::Gsp("invalid HDMI diagnostic selection"));
        }
        let firmware = FirmwareVramExclusions::from_reports(info, self.boot_report)?;
        let mut exclusions = Vec::new();
        exclusions
            .try_reserve_exact(self.live_vram.len().saturating_add(2))
            .map_err(|_| Error::Gsp("cannot retain HDMI VRAM exclusions"))?;
        exclusions.extend_from_slice(self.live_vram);
        exclusions.push(firmware.bar1_root);
        if self.instance_override.is_some() {
            // Preserve v231's scanout/sync placement while testing only the
            // instance address. The low page was v231's instance allocation.
            if info.fb_length != 0x2_0000_0000 || firmware.ceiling != 0x1_f5a0_0000
                || !self.live_vram.is_empty()
                || qualify_boot_copy_pool(info, self.boot_report)?
                    != (Range { addr: 0x208_0000, size: 0x1f086_0000 })
                || firmware.bar1_root.addr != 0x1_f44a_6000
                || info.bar2_pde_base != 0x1_f599_3000
            {
                return Err(Error::Gsp("exact x17 instance comparator unavailable"));
            }
            exclusions.push(Range { addr: 0x208_0000, size: 0x1_0000 });
        }
        let live = Some(exclusions.as_slice());
        let limit = firmware.ceiling.min(info.fb_length).min(1 << 37);
        if let Some(address) = self.instance_override {
            owner.reserve_instance_at(info, limit, live, address)?;
        } else {
            owner.reserve_instance(info, limit, live)?;
        }
        unsafe { owner.register_and_open_common(session, m, c, info) }?;

        if session.supported_display_mask(m, c)? & self.display_id == 0 {
            return Err(Error::Gsp("HDMI diagnostic connector does not match RM"));
        }
        let (link, _) = correlate_output(session, m, c, self.path, self.display_id)?
            .filter(|(_, connector)| *connector == self.connector)
            .ok_or(Error::Gsp("HDMI diagnostic connector does not match RM"))?;
        let edid = current_hdmi_edid(session, m, c, self.display_id)?
            .ok_or(Error::Gsp("HDMI diagnostic has no connected monitor"))?;
        let mode = if self.plain_tmds_4k30 || self.high_tmds_4k60 {
            if self.instance_override.is_some() || self.scanout_override.is_some()
                || self.second_scanout_override.is_some() || self.head != 0 || self.window != 0
            {
                return Err(Error::Gsp("4K pattern requires an unmodified single-image head0/window0"));
            }
            if self.plain_tmds_4k30 && self.high_tmds_4k60 {
                return Err(Error::Gsp("conflicting 4K HDMI mode profiles"));
            }
            if self.high_tmds_4k60 {
                scanout::qualify_scrambled_tmds_4k60(&edid)?
            } else {
                scanout::qualify_plain_tmds_4k30(&edid)?
            }
        } else {
            scanout::select_hdmi_mode(&edid)?
        };
        let timing = mode.timing();
        let scanout_extent = if let Some(address) = self.scanout_override {
            if self.instance_override != Some(0x1_f262_0000)
                || mode != HdmiMode::P1080p60 || address != 0x220_0000
            {
                return Err(Error::Gsp("exact x17 image comparator unavailable"));
            }
            owner.reserve_linear_scanout_at(info, limit, live,
                timing.hdisplay, timing.vdisplay, address)?
        } else {
            owner.reserve_linear_scanout(info, limit, live,
                timing.hdisplay, timing.vdisplay)?
        }.extent();
        let sync_extent = owner
            .reserve_sync_page(info, limit, live)?
            .extent();
        let second_extent = if let Some(address) = self.second_scanout_override {
            if self.scanout_override != Some(0x220_0000)
                || mode != HdmiMode::P1080p60
                || ![0x2a0_0000, 0x420_0000].contains(&address)
            {
                return Err(Error::Gsp("exact x17 second image comparator unavailable"));
            }
            Some(owner.reserve_second_scanout_at(info, limit, live,
                timing.hdisplay, timing.vdisplay, address)?.extent())
        } else { None };
        #[cfg(feature = "diag-r535-live-crc")]
        {
            owner.reserve_crc_page(info, limit, live)?;
            unsafe { owner.stage_crc_page(m, scratch) }?;
        }
        // The oracle image overlaps v250's sync address. The unchanged
        // allocator therefore selects the next safe sync page at 0x2090000;
        // image and sync addresses both change in this comparator.
        let expected_extents = if self.scanout_override.is_some() {
            (Range { addr: 0x220_0000, size: 0x7f_0000 },
             Range { addr: 0x209_0000, size: 0x1000 })
        } else {
            (Range { addr: 0x209_0000, size: 0x7f_0000 },
             Range { addr: 0x288_0000, size: 0x1000 })
        };
        if self.instance_override.is_some()
            && (scanout_extent != expected_extents.0 || sync_extent != expected_extents.1)
        {
            return Err(Error::Gsp("x17 display comparator changed VRAM placement"));
        }
        if self.second_scanout_override.is_some()
            && second_extent != self.second_scanout_override.map(|addr| Range {
                addr, size: 0x7f_0000,
            })
        {
            return Err(Error::Gsp("x17 second image placement changed"));
        }

        stage(owner, m, c, scratch, mode)?;
        owner.require_complete_scanout()?;
        #[cfg(feature = "diag-r535-identity-luts")]
        let lut_offsets = unsafe { owner.stage_identity_luts(info, limit, live, m, scratch) }?;
        #[cfg(not(feature = "diag-r535-live-crc"))]
        let image = unsafe {
            owner.bind_r535_scanout_and_sync(
                m,
                scratch,
                self.window,
                self.image_handle,
                self.sync_handle,
                info.fb_length,
            )
        }?;
        #[cfg(feature = "diag-r535-live-crc")]
        let image = unsafe {
            owner.bind_r535_scanout_sync_crc(m, scratch, self.window,
                self.image_handle, self.sync_handle,
                self.sync_handle.checked_add(2).ok_or(Error::Gsp("CRC handle overflow"))?,
                info.fb_length)
        }?;
        let plan = scanout::plan_mode(
            mode,
            self.head,
            self.window,
            self.present_heads,
            self.present_windows,
            image,
        )?;
        #[cfg(feature = "diag-r535-identity-luts")]
        let plan = {
            let mut plan = plan;
            plan.lut_offsets = Some(lut_offsets);
            plan
        };
        let native_bar_flush_status = if self.native_bar_flush {
            Some(flush_native_bar(m, c)?)
        } else {
            None
        };
        let channels = DisplayChannels::reserve(
            owner,
            self.window,
            self.present_windows,
            core_page,
            window_page,
        )?;
        let mode = plan.mode();
        Ok(PreparedHdmi {
            plan,
            channels,
            native_bar_flush_status,
            #[cfg(feature = "diag-r535-identity-luts")]
            identity_lut_addresses: lut_offsets.map(|offset| u64::from(offset) << 8),
            display_id: self.display_id,
            path: self.path,
            link,
            head: self.head,
            present_heads: self.present_heads,
            mode,
            sync_handle: self.sync_handle,
            sync_extent,
        })
    }
}

// Nouveau v6.12 selects tu102_bar_new for GA104 (nv174_chipset). Its native
// g84_bar_flush writes 1 to BAR0 + 0x070000 and waits for mask 0x2 to clear.
// r535_bar_new_ replaces this with a read through the BAR2 flush mapping.
// Use the native register as an explicit comparator for our BAR0 PRAMIN path.
fn flush_native_bar(m: &mut impl Mmio, c: &mut impl Clock) -> Result<u32, Error> {
    const REG: u32 = 0x070000;
    const PENDING: u32 = 0x2;
    // One immediate sample and up to two seconds of 1 ms polling delays.
    c.checkpoint()?;
    m.write(REG, 1);
    let status = crate::wait_for(m, c, REG, PENDING, 0, 2001, 1000)?;
    c.checkpoint()?;
    Ok(status)
}
