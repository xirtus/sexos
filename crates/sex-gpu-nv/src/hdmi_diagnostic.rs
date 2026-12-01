// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Prepare one initial GA104 HDMI diagnostic image under an existing owner.

const DCB_OUTPUT_TMDS: u8 = 0x02;

use crate::{
    copy_vm::PAGE_BYTES,
    dcb::DigitalPath,
    display::{ConfiguredHdmi, Connector, OutputResource, TmdsAssignment},
    display_dma::{ChannelStage, DisplayChannels},
    display_vram::DisplayVram,
    hdmi::SinkCaps,
    head_state::HeadModes,
    layout::Range,
    rm::{Session, StaticInfo},
    scanout::{self, HdmiMode, ScanoutPlan, ScanoutPuts},
    Clock, Dma, Error, Mmio,
};

/// The caller selects the connector and supplies inventory from the same boot.
pub struct HdmiDiagnostic<'a> {
    pub path: DigitalPath,
    pub connector: Connector,
    pub display_id: u32,
    pub head: u8,
    pub window: u8,
    pub present_heads: u8,
    pub present_windows: u32,
    pub firmware_start: u64,
    pub live_vram: &'a [Range],
    pub image_handle: u32,
    pub sync_handle: u32,
}

/// Verified image and RAMHT bindings, with reserved C67D/C67E DMA pages.
/// The caller retains the original display owner and DMA mappings.
pub struct PreparedHdmi {
    pub plan: ScanoutPlan,
    pub channels: DisplayChannels,
    display_id: u32,
    link: TmdsLink,
    head: u8,
    present_heads: u8,
    mode: HdmiMode,
    sync_handle: u32,
    sync_extent: Range,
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

        // R535 registers each DMA pushbuffer before allocating its channel.
        unsafe { self.channels.open(session, m, c, info) }?;
        let route = unsafe { acquired.configure(session, m, c, caps) }?;
        self.channels
            .stage_notified_hdmi(m, &self.plan, &route, self.sync_handle)
    }

    /// Publish the separate core owner update, then the interlocked window
    /// and core updates. Verify the active RM display before submitting AVI.
    ///
    /// # Safety
    /// Retain the original exclusive display owner, pushbuffers, route and
    /// mappings. The caller must arrange the link, composition and AVMute,
    /// and supply the capabilities from this sink. Keep everything pinned
    /// after an error until a verified teardown/reset. Never replay a commit.
    pub unsafe fn publish_staged(
        &mut self,
        owner: &DisplayVram,
        session: &mut Session<'_, '_>,
        m: &mut impl Mmio,
        c: &mut impl Clock,
        rgb_quant_selectable: bool,
        hdmi2_sink: bool,
    ) -> Result<(), Error> {
        let sync = owner
            .sync_page()
            .filter(|sync| sync.extent() == self.sync_extent)
            .ok_or(Error::Gsp("HDMI diagnostic sync page does not match owner"))?;
        let completed = unsafe { self.channels.commit_notified_hdmi(m, c, sync) }?;
        unsafe { completed.send_avi(session, m, c, rgb_quant_selectable, hdmi2_sink) }
    }

    /// Apply the R535 SOR allocation used by Nouveau. Protect unavailable,
    /// armed and RM-reserved SORs as well as any caller-supplied exclusions.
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
        let armed = heads.armed_sors(m)?;
        let mut unavailable = excluded | (!armed.present & 0xf);
        for (id, &control) in armed.control.iter().enumerate() {
            if armed.present & (1 << id) != 0 && control as u8 != 0 {
                unavailable |= 1 << id;
            }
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
    /// GPU. The inventory must cover all live VRAM and come from the same
    /// epoch as the DCB path and RM connector. The aperture
    /// must target local VRAM. The two coherent DMA pages must be pinned and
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
        scanout::validate_head_window(
            self.head,
            self.window,
            self.present_heads,
            self.present_windows,
        )?;
        if !self.display_id.is_power_of_two()
            || !self.path.hdmi_enabled
            || self.path.output_type != DCB_OUTPUT_TMDS
            || !matches!(self.path.connector_type, 0x60 | 0x61 | 0x63)
            || self.path.possible_heads & (1 << self.head) == 0
        {
            return Err(Error::Gsp("invalid HDMI diagnostic selection"));
        }
        let live = Some(self.live_vram);
        owner.reserve_instance(info, self.firmware_start, live)?;
        unsafe { owner.register_and_open_common(session, m, c, info) }?;

        if session.supported_display_mask(m, c)? & self.display_id == 0 {
            return Err(Error::Gsp("HDMI diagnostic connector does not match RM"));
        }
        let output = session.output_resource(m, c, self.display_id)?;
        if output.dcb_index != u32::from(self.path.dcb_index)
            || !session
                .connector_data(m, c, self.display_id)?
                .entries()
                .contains(&self.connector)
        {
            return Err(Error::Gsp("HDMI diagnostic connector does not match RM"));
        }
        let link = TmdsLink::hdmi(output)?;
        let edid = session
            .tmds_monitor(m, c, self.display_id)?
            .ok_or(Error::Gsp("HDMI diagnostic has no connected monitor"))?;
        if !edid.hdmi || edid.bad_extensions != 0 {
            return Err(Error::Gsp("HDMI diagnostic requires a valid HDMI EDID"));
        }
        let timing = scanout::select_hdmi_mode(&edid)?.timing();
        owner.reserve_linear_scanout(
            info,
            self.firmware_start,
            live,
            timing.hdisplay,
            timing.vdisplay,
        )?;
        let sync_extent = owner
            .reserve_sync_page(info, self.firmware_start, live)?
            .extent();

        unsafe { owner.stage_scanout_test_pattern(m, scratch) }?;
        let image = unsafe {
            owner.bind_scanout_and_sync(
                m,
                scratch,
                self.window,
                self.image_handle,
                self.sync_handle,
            )
        }?;
        let plan = scanout::plan_hdmi(
            &edid,
            self.head,
            self.window,
            self.present_heads,
            self.present_windows,
            image,
        )?;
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
            display_id: self.display_id,
            link,
            head: self.head,
            present_heads: self.present_heads,
            mode,
            sync_handle: self.sync_handle,
            sync_extent,
        })
    }
}
