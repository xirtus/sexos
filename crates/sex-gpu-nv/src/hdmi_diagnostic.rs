// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Prepare one initial GA104 HDMI diagnostic image under an existing owner.

use sex_kms::edid::Edid;

const DCB_OUTPUT_TMDS: u8 = 0x02;

use crate::{
    copy_vm::PAGE_BYTES,
    dcb::DigitalPath,
    display::Connector,
    display_dma::DisplayChannels,
    display_vram::DisplayVram,
    layout::Range,
    rm::{Session, StaticInfo},
    scanout::{self, ScanoutPlan},
    Clock, Dma, Error, Mmio,
};

/// The caller selects the connector and supplies inventory from the same boot.
pub struct HdmiDiagnostic<'a> {
    pub path: DigitalPath,
    pub connector: Connector,
    pub display_id: u32,
    pub edid: &'a Edid,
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
}

impl HdmiDiagnostic<'_> {
    /// Reserve private VRAM, correlate the selected output with RM, stage
    /// color bars, and prepare the initial scanout and channel reservations.
    /// Channel opening and physical SOR acquisition are subsequent operations.
    ///
    /// # Safety
    /// The owner has exclusive control of a fresh GA104 display epoch,
    /// serialized VRAM/PRAMIN access, and an already open RM device on this
    /// GPU. The inventory must cover all live VRAM and come from the same
    /// epoch as the DCB path, RM connector, and validated EDID. The aperture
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
            || !self.edid.hdmi
            || self.edid.bad_extensions != 0
        {
            return Err(Error::Gsp("invalid HDMI diagnostic selection"));
        }
        let timing = scanout::select_hdmi_mode(self.edid)?.timing();
        let live = Some(self.live_vram);
        owner.reserve_instance(info, self.firmware_start, live)?;
        owner.reserve_linear_scanout(
            info,
            self.firmware_start,
            live,
            timing.hdisplay,
            timing.vdisplay,
        )?;
        owner.reserve_sync_page(info, self.firmware_start, live)?;
        unsafe { owner.register_and_open_common(session, m, c, info) }?;

        if session.supported_display_mask(m, c)? & self.display_id == 0
            || !session.display_connected(m, c, self.display_id)?
            || session.output_resource(m, c, self.display_id)?.dcb_index
                != u32::from(self.path.dcb_index)
            || !session
                .connector_data(m, c, self.display_id)?
                .entries()
                .contains(&self.connector)
        {
            return Err(Error::Gsp("HDMI diagnostic connector does not match RM"));
        }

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
            self.edid,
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
        Ok(PreparedHdmi { plan, channels })
    }
}
