// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Display-common inventory controls from NVIDIA 535.113.01 ctrl0073system.h
//! and ctrl0073specific.h. Call after display instance memory is registered.
extern crate alloc;

use alloc::vec::Vec;
use crate::rm::{Session, CLIENT, CONTROL_HDR, DEVICE};
use crate::scanout::HdmiMode;
use crate::{rd32, rd64, wr32, wr64, Clock, Error, Mmio};

pub const WRITE_INST_MEM: u32 = 0x2080_0a49;
const DISPLAY_COMMON: u32 = 0x0073_0000;
const NV04_DISPLAY_COMMON: u32 = 0x73;
const GET_SUPPORTED: u32 = 0x0073_0120;
const GET_CONNECT_STATE: u32 = 0x0073_0122;
const GET_ACTIVE: u32 = 0x0073_0126;
const GET_SCANLINE: u32 = 0x0073_0108;
const OR_GET_INFO: u32 = 0x0073_028b;
const DFP_GET_INFO: u32 = 0x0073_1140;
const GET_EDID_V2: u32 = 0x0073_0245;
const GET_CONNECTOR_DATA: u32 = 0x0073_0250;

/// Parsed EDID with the identity of the exact bytes RM returned. The
/// fingerprint is for comparing two reads, not for authenticating a sink.
pub(crate) struct TmdsEdidSnapshot {
    pub edid: sex_kms::edid::Edid,
    pub bytes: usize,
    pub fingerprint: u64,
    pub(crate) raw: Vec<u8>,
}

fn edid_fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    })
}

/// Encode the R535 internal subdevice control for a planned, held extent.
pub fn instance_memory_params(instance: &crate::display_vram::DisplayInstance) -> [u8; 24] {
    let extent = instance.extent();
    let mut params = [0; 24];
    wr64(&mut params, 0, extent.addr);
    wr64(&mut params, 8, extent.size);
    wr32(&mut params, 16, 2); // ADDR_FBMEM
    wr32(&mut params, 20, 2); // NV_MEMORY_WRITECOMBINED
    params
}

/// Monotonic receipts for this reservation and GPU ownership epoch. An
/// unconfirmed operation may have taken effect even when its reply failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommonStage {
    Reserved,
    RegistrationUnconfirmed,
    /// Registration succeeded. The subsequent allocation has no success receipt.
    AllocationUnconfirmed,
    Open,
}

pub struct TmdsAssignment {
    display: u32,
    excluded: u8,
    sor: u8,
    params: [u8; crate::sor::PARAM_BYTES],
    configuration_attempted: bool,
}

/// Route methods whose HDMI controls received success receipts from RM.
/// An HDMI infoframe and a completed display commit are still required.
pub struct ConfiguredHdmi {
    pub(crate) head: u8,
    pub(crate) display: u32,
    pub(crate) mode: HdmiMode,
    pub(crate) core: [crate::scanout::Method; 2],
}

#[derive(Debug, PartialEq, Eq)]
pub struct CompletedHdmi {
    pub(crate) head: u8,
    pub(crate) display: u32,
    pub(crate) mode: HdmiMode,
}

impl CompletedHdmi {
    /// Issue AVI after the notified commit and before any AVMute clear.
    ///
    /// # Safety
    /// The caller retains this display's exclusive route in the same RM
    /// session, with its link and active output. Supply capabilities observed
    /// from that sink and retain the route after any failure.
    pub unsafe fn send_avi(
        &self, s: &mut Session<'_, '_>, m: &mut impl Mmio, c: &mut impl Clock,
        rgb_quant_selectable: bool, hdmi2_sink: bool,
    ) -> Result<(), Error> {
        if s.active_display(m, c, u32::from(self.head))? != Some(self.display) {
            return Err(Error::Gsp("committed HDMI display is not active on its head"));
        }
        let params = crate::hdmi::avi_control(self.mode, self.display, rgb_quant_selectable, hdmi2_sink)?;
        s.write_display_control(m, c, crate::hdmi::SET_OD_PACKET, &params)
    }

    /// Issue the R535 GCP AVMUTE-disable packet after AVI. This opt-in
    /// diagnostic asks the R535 packet library to enable HDMI data islands.
    /// # Safety
    /// Retain the qualified HDMI route and verify the same sink and GPU epoch.
    #[cfg(feature = "diag-hdmi-gcp-unmute")]
    pub unsafe fn send_gcp_unmute(
        &self, s: &mut Session<'_, '_>, m: &mut impl Mmio, c: &mut impl Clock,
    ) -> Result<(), Error> {
        if s.active_display(m, c, u32::from(self.head))? != Some(self.display) {
            return Err(Error::Gsp("GCP HDMI display is not active on its head"));
        }
        let params = crate::hdmi::gcp_unmute_control(self.display)?;
        s.write_display_control(m, c, crate::hdmi::SET_OD_PACKET, &params)
    }
}

impl TmdsAssignment {
    pub fn sor(&self) -> u8 { self.sor }

    pub(crate) fn display_id(&self) -> u32 { self.display }

    /// The armed link and head inventory must be from this same connection.
    pub fn vic16(&self, link: u8, head: u8, present_heads: u8, caps: crate::hdmi::SinkCaps)
        -> Result<crate::hdmi::HdmiFragments, Error>
    {
        crate::hdmi::vic16_fragments(&self.params, self.display, self.excluded, link, head, present_heads, caps)
    }

    /// Apply the R535 HDMI controls for the 1080p60 path.
    ///
    /// # Safety
    /// Keep this route exclusive in the same session and epoch. Verify the
    /// sink's 1080p60 support, acquired link and head, and complete any
    /// required sink-side SCDC setup before calling. An error retains the
    /// route and must not be followed by another configuration attempt.
    pub unsafe fn configure_vic16(
        &mut self, s: &mut Session<'_, '_>, m: &mut impl Mmio, c: &mut impl Clock,
        link: u8, head: u8, present_heads: u8, caps: crate::hdmi::SinkCaps,
    ) -> Result<ConfiguredHdmi, Error> {
        unsafe { self.configure_hdmi(s, m, c, link, head, present_heads, caps, HdmiMode::P1080p60) }
    }

    /// Apply the R535 HDMI controls in Nouveau's order for the selected mode.
    ///
    /// # Safety
    /// Keep the route exclusive in the same session and epoch. Verify the
    /// sink, timing, acquired link and head, and complete any required
    /// sink-side SCDC setup. Retain the route after any failure.
    pub unsafe fn configure_hdmi(
        &mut self, s: &mut Session<'_, '_>, m: &mut impl Mmio, c: &mut impl Clock,
        link: u8, head: u8, present_heads: u8, caps: crate::hdmi::SinkCaps, mode: HdmiMode,
    ) -> Result<ConfiguredHdmi, Error> {
        if self.configuration_attempted {
            return Err(Error::Gsp("HDMI configuration already attempted"));
        }
        let fragments = crate::hdmi::single_link_fragments(&self.params, self.display, self.excluded, link, head, present_heads, caps)?;
        self.configuration_attempted = true;
        for (cmd, params) in fragments.controls {
            s.write_display_control(m, c, cmd, &params)?;
        }
        Ok(ConfiguredHdmi { head, display: self.display, mode, core: fragments.core })
    }
}

impl crate::display_vram::DisplayInstance {
    pub fn common_stage(&self) -> CommonStage { self.registration }
}

impl crate::display_vram::DisplayVram {
    /// Register the reserved instance and open the display-common object once.
    /// Keep the owner pinned through verified GPU teardown or reset.
    ///
    /// # Safety
    /// The caller must hold exclusive display ownership for this boot, verify
    /// all live VRAM exclusions, reserve the common handle in its open RM
    /// device, and supply the internal handles from this same live session.
    pub unsafe fn register_and_open_common(&mut self, session: &mut Session<'_, '_>,
        m: &mut impl Mmio, c: &mut impl Clock, info: &crate::rm::StaticInfo) -> Result<(), Error>
    {
        use crate::rm;
        let i = self.instance_mut().ok_or(Error::Gsp("missing display instance reservation"))?;
        if i.registration != CommonStage::Reserved {
            return Err(Error::Gsp("display registration already attempted"));
        }
        let params = instance_memory_params(i);
        let mut ctl = [0; CONTROL_HDR + 24];
        rm::control_request(&mut ctl, info.internal_client, info.internal_subdevice, WRITE_INST_MEM, &params);
        i.registration = CommonStage::RegistrationUnconfirmed;
        let r = session.call(m, c, rm::FN_GSP_RM_CONTROL, &ctl)?;
        if r.len() < CONTROL_HDR || r[..12] != ctl[..12] {
            return Err(Error::Gsp("uncorrelated display instance registration"));
        }
        let status = rd32(r, 12).unwrap();
        if status != 0 { return Err(Error::Rm { what: WRITE_INST_MEM, status }); }
        i.registration = CommonStage::AllocationUnconfirmed;
        session.open_display_common(m, c)?;
        i.registration = CommonStage::Open;
        Ok(())
    }

    /// Request one external TMDS assignment for this display owner. Retain
    /// ownership after any unconfirmed reply and leave the route reserved.
    ///
    /// # Safety
    /// Establish exclusive display ownership, verify that this display ID is
    /// an external TMDS sink, and supply every occupied or reserved SOR in
    /// `excluded`. The open RM session must be from this owner.
    pub unsafe fn assign_tmds(&mut self, session: &mut Session<'_, '_>, m: &mut impl Mmio,
        c: &mut impl Clock, display: u32, excluded: u8,
    ) -> Result<TmdsAssignment, Error> {
        use crate::sor;
        let request = sor::external_assignment(display, excluded)?;
        let i = self.instance_mut().ok_or(Error::Gsp("missing display instance"))?;
        if i.registration != CommonStage::Open || i.tmds_attempted {
            return Err(Error::Gsp("display route assignment unavailable"));
        }
        i.tmds_attempted = true;
        let params = session.sor_control(m, c, &request)?;
        let sor = sor::assigned_external(&params, display, excluded)?;
        Ok(TmdsAssignment { display, excluded, sor, params, configuration_attempted: false })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Connector {
    pub index: u32,
    pub kind: u32,
    pub location: u32,
}

/// Firmware's digital flat panel flags from R535 ctrl0073dfp.h.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DfpInfo {
    pub flags: u32,
    pub flags2: u32,
}

impl DfpInfo {
    pub fn hdmi_capable(self) -> bool { self.flags & (1 << 8) != 0 }
    pub fn hdmi_allowed(self) -> bool { self.flags & (1 << 14) != 0 }
}

/// A single R535 raster-generator observation for an active display head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveScanline {
    pub head: u8,
    pub display: u32,
    pub line: u32,
}

/// R535 output resource for a single display ID. The protocol is interpreted
/// within the resource type (for example, SOR TMDS and DP).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputResource {
    pub index: u32,
    pub resource_type: u32,
    pub protocol: u32,
    pub dither_type: u32,
    pub dither_algorithm: u32,
    pub location: u32,
    pub root_port_id: u32,
    pub dcb_index: u32,
    pub vbios_address: u64,
    pub lit_by_vbios: bool,
    pub dynamic: bool,
}

/// RM's active display and correlated physical resource for one head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveOutput {
    pub display: u32,
    pub resource: OutputResource,
}

/// Firmware-reported routes and the separately saved XBAR configuration.
/// This observation does not grant SOR or VRAM ownership.
#[derive(Debug)]
pub struct SorRouteInventory {
    pub active: [Option<ActiveOutput>; 4],
    pub saved: Result<crate::sor::SorMap, Error>,
}

#[derive(Debug)]
pub struct ConnectorData {
    pub flags: u32,
    pub ddc_partners: u32,
    pub platform: u32,
    entries: [Connector; 4],
    count: usize,
}

impl ConnectorData {
    pub fn entries(&self) -> &[Connector] { &self.entries[..self.count] }
}

fn display_params<const N: usize>(display_id: u32, offset: usize) -> Result<[u8; N], Error> {
    if !display_id.is_power_of_two() { return Err(Error::Gsp("expected one display ID")); }
    let mut params = [0; N];
    wr32(&mut params, offset, display_id);
    Ok(params)
}

impl Session<'_, '_> {
    fn write_display_control(&mut self, m: &mut impl Mmio, c: &mut impl Clock, cmd: u32,
                             params: &[u8]) -> Result<(), Error> {
        let mut scratch = [0; CONTROL_HDR + 120];
        let req = scratch.get_mut(..CONTROL_HDR + params.len())
            .ok_or(Error::Gsp("display control payload too large"))?;
        crate::rm::control_request(req, CLIENT, DISPLAY_COMMON, cmd, params);
        let reply = self.call(m, c, crate::rm::FN_GSP_RM_CONTROL, req)?;
        if reply.len() < CONTROL_HDR || reply[..12] != req[..12] {
            return Err(Error::Gsp("uncorrelated HDMI control reply"));
        }
        let status = rd32(reply, 12).unwrap();
        if status != 0 { return Err(Error::Rm { what: cmd, status }); }
        let size = rd32(reply, 16).unwrap() as usize;
        let header_only = reply.len() == CONTROL_HDR && (size == 0 || size == params.len());
        if !header_only && (reply.len() != req.len() || size != params.len()) {
            return Err(Error::Gsp("invalid HDMI control response length"));
        }
        Ok(())
    }

    /// Publish sink ELD and presence through the exact R535 display-common ABI.
    pub fn set_eld_audio_caps(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                              display: u32, head: u8, edid: &sex_kms::edid::Edid)
        -> Result<(), Error>
    {
        let params = crate::hdmi::eld_audio_caps_control(display, head, edid)?;
        self.write_display_control(m, c, crate::hdmi::SET_ELD_AUDIO_CAPS, &params)
    }

    /// Permit audio sample/timestamp packets only after Bell verified routed ELD.
    pub fn set_audio_enable(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                            display: u32, enable: bool) -> Result<(), Error> {
        let params = crate::hdmi::audio_enable_control(display, enable)?;
        self.write_display_control(m, c, crate::hdmi::SET_AUDIO_ENABLE, &params)
    }

    /// Allocate the display-common object under the driver's already-open device.
    pub fn open_display_common(&mut self, m: &mut impl Mmio, c: &mut impl Clock) -> Result<(), Error> {
        const ALLOC_HDR: usize = crate::rm::ALLOC_HDR;
        let mut request = [0; ALLOC_HDR];
        crate::rm::alloc_request(&mut request, CLIENT, DEVICE, DISPLAY_COMMON, NV04_DISPLAY_COMMON, &[]);
        let reply = self.call(m, c, crate::rm::FN_GSP_RM_ALLOC, &request)?;
        if reply.len() < ALLOC_HDR || reply[..16] != request[..16] || rd32(reply, 20) != Some(0) {
            return Err(Error::Gsp("uncorrelated display common allocation"));
        }
        let status = rd32(reply, 16).unwrap();
        if status != 0 { return Err(Error::Rm { what: NV04_DISPLAY_COMMON, status }); }
        Ok(())
    }

    pub(crate) fn close_display_common(&mut self, m: &mut impl Mmio, c: &mut impl Clock) -> Result<(), Error> {
        self.free(m, c, CLIENT, DISPLAY_COMMON)
    }

    pub fn supported_display_mask(&mut self, m: &mut impl Mmio, c: &mut impl Clock) -> Result<u32, Error> {
        let reply = self.control(m, c, CLIENT, DISPLAY_COMMON, GET_SUPPORTED, &[0; 12])?;
        Ok(rd32(reply, 4).unwrap())
    }

    /// A zero input display ID reads RM's saved SOR map. This call does not
    /// request assignment or establish current connector ownership.
    pub fn saved_sor_map(&mut self, m: &mut impl Mmio, c: &mut impl Clock) -> Result<crate::sor::SorMap, Error> {
        let params = self.sor_control(m, c, &crate::sor::query_saved_map())?;
        crate::sor::decode_map(&params)
    }

    fn sor_control(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                   params: &[u8; crate::sor::PARAM_BYTES]) -> Result<[u8; crate::sor::PARAM_BYTES], Error> {
        use crate::{rm, sor};
        let mut req = [0; CONTROL_HDR + sor::PARAM_BYTES];
        rm::control_request(&mut req, CLIENT, DISPLAY_COMMON, sor::DFP_ASSIGN_SOR, params);
        let reply = self.call(m, c, rm::FN_GSP_RM_CONTROL, &req)?;
        if reply.get(..12) != Some(&req[..12]) {
            return Err(Error::Gsp("unexpected SOR control reply"));
        }
        match rd32(reply, 12) {
            Some(0) if rd32(reply, 16) == Some(sor::PARAM_BYTES as u32) && reply.len() == req.len() =>
                Ok(reply[CONTROL_HDR..].try_into().unwrap()),
            Some(status) if status != 0 => Err(Error::Rm { what: sor::DFP_ASSIGN_SOR, status }),
            _ => Err(Error::Gsp("invalid SOR control reply length")),
        }
    }

    /// Return the display active on a head, including firmware-inherited routes.
    /// The R535 client-only filter is intentionally clear.
    pub fn active_display(&mut self, m: &mut impl Mmio, c: &mut impl Clock, head: u32)
        -> Result<Option<u32>, Error>
    {
        let mut request = [0; CONTROL_HDR + 16];
        let mut params = [0; 16];
        wr32(&mut params, 4, head);
        crate::rm::control_request(&mut request, CLIENT, DISPLAY_COMMON, GET_ACTIVE, &params);
        let reply = self.call(m, c, crate::rm::FN_GSP_RM_CONTROL, &request)?;
        if reply.get(..12) != Some(&request[..12]) {
            return Err(Error::Gsp("uncorrelated active display reply"));
        }
        match rd32(reply, 12) {
            Some(0) if reply.len() == request.len() && rd32(reply, 16) == Some(16) => {}
            Some(status) if status != 0 => return Err(Error::Rm { what: GET_ACTIVE, status }),
            _ => return Err(Error::Gsp("invalid active display reply length")),
        }
        let params = &reply[CONTROL_HDR..];
        if params[..12] != request[CONTROL_HDR..CONTROL_HDR + 12] {
            return Err(Error::Gsp("active display reply for different head"));
        }
        match rd32(params, 12).unwrap() {
            0 => Ok(None),
            id if id.is_power_of_two() => Ok(Some(id)),
            _ => Err(Error::Gsp("active display reply has multiple IDs")),
        }
    }

    /// Open a temporary read-only display-common object, query every present
    /// GA104 head with the client filter clear, and require cleanup acknowledgment
    /// before returning the inventory. An unconfirmed cleanup keeps the session
    /// unqualified for unload. Call only with the display-common handle
    /// available in the current session. This does not establish SOR or VRAM
    /// ownership.
    pub fn inspect_active_displays(
        &mut self, m: &mut impl Mmio, c: &mut impl Clock, present: u8,
    ) -> Result<[Option<u32>; 4], Error> {
        self.inspect_display_common(m, c, present, |session, m, c| session.active_displays(m, c, present))
    }

    /// Observe each head's current RM route and close the temporary client.
    /// This records inherited active SOR routes without making a new assignment.
    pub fn inspect_active_outputs(
        &mut self, m: &mut impl Mmio, c: &mut impl Clock, present: u8,
    ) -> Result<[Option<ActiveOutput>; 4], Error> {
        self.inspect_display_common(m, c, present, |session, m, c| session.active_outputs(m, c, present))
    }

    /// Compare inherited active routes with the saved XBAR map using one
    /// temporary display-common object. An unsupported saved-map query still
    /// leaves the active routes useful if cleanup succeeds and RM stays healthy.
    pub fn inspect_sor_routes(
        &mut self, m: &mut impl Mmio, c: &mut impl Clock, present: u8,
    ) -> Result<SorRouteInventory, Error> {
        self.inspect_display_common(m, c, present, |session, m, c| {
            let active = session.active_outputs(m, c, present)?;
            let saved = session.saved_sor_map(m, c);
            Ok(SorRouteInventory { active, saved })
        })
    }

    fn inspect_display_common<M: Mmio, C: Clock, T>(
        &mut self, m: &mut M, c: &mut C, present: u8,
        inspect: impl FnOnce(&mut Self, &mut M, &mut C) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if present == 0 || present & !0xf != 0 || self.first_fault().is_some() {
            return Err(Error::Gsp("unqualified active display inventory"));
        }
        self.open_display_common(m, c)?;
        let result = inspect(self, m, c);
        if self.first_fault().is_some() {
            return Err(Error::Gsp("fault during active display inventory"));
        }
        self.close_display_common(m, c)?;
        result
    }

    fn active_displays(&mut self, m: &mut impl Mmio, c: &mut impl Clock, present: u8)
        -> Result<[Option<u32>; 4], Error>
    {
        let mut displays = [None; 4];
        for (head, display) in displays.iter_mut().enumerate() {
            if present & (1 << head) != 0 {
                if self.first_fault().is_some() {
                    return Err(Error::Gsp("fault during active display inventory"));
                }
                *display = self.active_display(m, c, head as u32)?;
            }
        }
        Ok(displays)
    }

    /// Query active resources using the caller's already-open display common.
    pub(crate) fn active_outputs(&mut self, m: &mut impl Mmio, c: &mut impl Clock, present: u8)
        -> Result<[Option<ActiveOutput>; 4], Error>
    {
        let displays = self.active_displays(m, c, present)?;
        let mut routes = [None; 4];
        for (route, display) in routes.iter_mut().zip(displays) {
            if let Some(display) = display {
                if self.first_fault().is_some() {
                    return Err(Error::Gsp("fault during active display inventory"));
                }
                *route = Some(ActiveOutput { display, resource: self.output_resource(m, c, display)? });
            }
        }
        if self.active_displays(m, c, present)? != displays || self.first_fault().is_some() {
            return Err(Error::Gsp("active display inventory changed during route query"));
        }
        for route in routes.iter().flatten() {
            if self.output_resource(m, c, route.display)? != route.resource || self.first_fault().is_some() {
                return Err(Error::Gsp("active output resource changed during route query"));
            }
        }
        Ok(routes)
    }

    /// Read the RG scanline for the selected GA104 head. RM must report the
    /// same display on that head before and after the read. An invalid mode
    /// yields `None`. This observation gives neither timing nor sink lock.
    pub fn active_scanline(&mut self, m: &mut impl Mmio, c: &mut impl Clock,
                           head: u8, display: u32) -> Result<Option<ActiveScanline>, Error> {
        if head >= 4 || !display.is_power_of_two() {
            return Err(Error::Gsp("invalid scanline target"));
        }
        let rm_head = u32::from(head);
        if self.active_display(m, c, rm_head)? != Some(display) {
            return Err(Error::Gsp("scanline display is not active on its head"));
        }
        // R535 ctrl0073system.h, NV0073_CTRL_SYSTEM_GET_SCANLINE_PARAMS.
        const PARAM_BYTES: usize = 20;
        let mut params = [0; PARAM_BYTES];
        wr32(&mut params, 4, rm_head);
        let mut request = [0; CONTROL_HDR + PARAM_BYTES];
        crate::rm::control_request(&mut request, CLIENT, DISPLAY_COMMON, GET_SCANLINE, &params);
        let reply = self.call(m, c, crate::rm::FN_GSP_RM_CONTROL, &request)?;
        if reply.get(..12) != Some(&request[..12]) {
            return Err(Error::Gsp("uncorrelated scanline control reply"));
        }
        match rd32(reply, 12) {
            Some(0) if rd32(reply, 16) == Some(PARAM_BYTES as u32) && reply.len() == request.len() => {}
            Some(status) if status != 0 => return Err(Error::Rm { what: GET_SCANLINE, status }),
            _ => return Err(Error::Gsp("invalid scanline control reply length")),
        }
        let reply = &reply[CONTROL_HDR..];
        if reply[..8] != params[..8] {
            return Err(Error::Gsp("scanline reply for different head"));
        }
        let line = rd32(reply, 8).unwrap();
        if self.active_display(m, c, rm_head)? != Some(display) {
            return Err(Error::Gsp("scanline display changed during sample"));
        }
        Ok((line != u32::MAX).then_some(ActiveScanline { head, display, line }))
    }

    /// Resolve the physical output resource associated with one RM display ID.
    pub fn output_resource(&mut self, m: &mut impl Mmio, c: &mut impl Clock, id: u32)
        -> Result<OutputResource, Error>
    {
        let params = display_params::<56>(id, 4)?;
        let r = self.control(m, c, CLIENT, DISPLAY_COMMON, OR_GET_INFO, &params)?;
        if r[..8] != params[..8] { return Err(Error::Gsp("output resource reply for different display")); }
        if r[48] > 1 || r[49] > 1 { return Err(Error::Gsp("invalid output resource flags")); }
        Ok(OutputResource {
            index: rd32(r, 8).unwrap(), resource_type: rd32(r, 12).unwrap(),
            protocol: rd32(r, 16).unwrap(), dither_type: rd32(r, 20).unwrap(),
            dither_algorithm: rd32(r, 24).unwrap(), location: rd32(r, 28).unwrap(),
            root_port_id: rd32(r, 32).unwrap(), dcb_index: rd32(r, 36).unwrap(),
            vbios_address: rd64(r, 40).unwrap(), lit_by_vbios: r[48] == 1, dynamic: r[49] == 1,
        })
    }

    pub fn display_connected(&mut self, m: &mut impl Mmio, c: &mut impl Clock, id: u32) -> Result<bool, Error> {
        let params = display_params::<16>(id, 8)?;
        let reply = self.control(m, c, CLIENT, DISPLAY_COMMON, GET_CONNECT_STATE, &params)?;
        let connected = rd32(reply, 8).unwrap();
        // R535 returns a subset of the requested mask and preserves the
        // subdevice and detection flags.
        if reply[..8] != params[..8] || connected & !id != 0 {
            return Err(Error::Gsp("uncorrelated display connection state"));
        }
        Ok(connected == id)
    }

    /// Query RM capabilities for an already detected digital display.
    pub(crate) fn dfp_info(&mut self, m: &mut impl Mmio, c: &mut impl Clock, id: u32) -> Result<DfpInfo, Error> {
        let params = display_params::<16>(id, 4)?;
        let reply = self.control(m, c, CLIENT, DISPLAY_COMMON, DFP_GET_INFO, &params)?;
        if reply[..8] != params[..8] {
            return Err(Error::Gsp("DFP info reply for different display"));
        }
        Ok(DfpInfo { flags: rd32(reply, 8).unwrap(), flags2: rd32(reply, 12).unwrap() })
    }

    /// Query a TMDS/HDMI display ID. A disconnected output has no EDID.
    /// R535 reads HDMI through DDC with zero flags; DisplayPort uses AUX.
    pub fn tmds_monitor(&mut self, m: &mut impl Mmio, c: &mut impl Clock, id: u32)
        -> Result<Option<sex_kms::edid::Edid>, Error>
    {
        if !self.display_connected(m, c, id)? { return Ok(None); }
        self.read_tmds_edid(m, c, id).map(Some)
    }

    pub(crate) fn read_tmds_edid(&mut self, m: &mut impl Mmio, c: &mut impl Clock, id: u32)
        -> Result<sex_kms::edid::Edid, Error>
    {
        self.read_tmds_edid_snapshot(m, c, id).map(|snapshot| snapshot.edid)
    }

    /// Require two identical complete EDID replies before using a connected
    /// sink for a first HDMI mode. Hotplug and DDC can change between calls.
    pub(crate) fn stable_tmds_edid(&mut self, m: &mut impl Mmio, c: &mut impl Clock, id: u32)
        -> Result<Option<TmdsEdidSnapshot>, Error>
    {
        if !self.display_connected(m, c, id)? {
            return Ok(None);
        }
        let first = self.read_tmds_edid_snapshot(m, c, id)?;
        let second = self.read_tmds_edid_snapshot(m, c, id)?;
        if first.raw != second.raw
        {
            return Err(Error::Gsp("HDMI EDID changed between reads"));
        }
        // GET_EDID_V2 may return a cached reply after a hot-unplug. The
        // R535 connection control is read-only; sample it again before
        // admitting the byte-stable sink to mode preparation.
        if !self.display_connected(m, c, id)? {
            return Ok(None);
        }
        Ok(Some(first))
    }

    /// Recheck a prepared HDMI sink immediately before publishing its first
    /// display update. The stable read includes a post-EDID connection query.
    /// A fingerprint is an epoch comparison only, not sink authentication.
    pub fn verify_tmds_snapshot(
        &mut self, m: &mut impl Mmio, c: &mut impl Clock, id: u32,
        expected_bytes: usize, expected_fingerprint: u64,
    ) -> Result<(), Error> {
        let current = self.stable_tmds_edid(m, c, id)?
            .ok_or(Error::Gsp("HDMI EDID lost before display update"))?;
        if current.bytes != expected_bytes || current.fingerprint != expected_fingerprint {
            return Err(Error::Gsp("HDMI EDID changed before display update"));
        }
        Ok(())
    }

    pub(crate) fn read_tmds_edid_snapshot(&mut self, m: &mut impl Mmio, c: &mut impl Clock, id: u32)
        -> Result<TmdsEdidSnapshot, Error>
    {
        use sex_kms::edid::{total_len, Edid, EdidError, BLOCK};
        const EDID_HDR: usize = 16;
        const MAX_EDID: usize = 2048;
        let mut frame = [0; CONTROL_HDR + EDID_HDR + MAX_EDID];
        wr32(&mut frame, CONTROL_HDR + 4, id);
        let reply = self.control_frame(m, c, CLIENT, DISPLAY_COMMON, GET_EDID_V2, &mut frame)?;
        if rd32(reply, 0) != Some(0) || rd32(reply, 4) != Some(id) {
            return Err(Error::Gsp("TMDS EDID reply for different display"));
        }
        let size = rd32(reply, 8).unwrap() as usize;
        let bytes = reply[EDID_HDR..].get(..size).ok_or(Error::Gsp("oversized TMDS EDID"))?;
        if size % BLOCK != 0 || size < total_len(bytes) {
            return Err(Error::Gsp("incomplete TMDS EDID"));
        }
        let edid = Edid::parse(bytes).map_err(|error| Error::Gsp(match error {
            EdidError::TooShort => "short TMDS EDID",
            EdidError::BadHeader => "invalid TMDS EDID header",
            EdidError::BadChecksum => "invalid TMDS EDID checksum",
        }))?;
        let mut raw = Vec::new();
        raw.try_reserve_exact(size).map_err(|_| Error::Gsp("cannot retain HDMI EDID bytes"))?;
        raw.extend_from_slice(bytes);
        Ok(TmdsEdidSnapshot { edid, bytes: size, fingerprint: edid_fingerprint(bytes), raw })
    }

    pub fn connector_data(&mut self, m: &mut impl Mmio, c: &mut impl Clock, id: u32) -> Result<ConnectorData, Error> {
        let params = display_params::<72>(id, 4)?;
        let reply = self.control(m, c, CLIENT, DISPLAY_COMMON, GET_CONNECTOR_DATA, &params)?;
        if reply[..8] != params[..8] { return Err(Error::Gsp("connector reply for different display")); }
        let count = rd32(reply, 16).unwrap() as usize;
        let mut entries = [Connector::default(); 4];
        let valid = entries.get_mut(..count).ok_or(Error::Gsp("too many display connectors"))?;
        for (entry, record) in valid.iter_mut().zip(reply[20..68].chunks_exact(12)) {
            *entry = Connector {
                index: rd32(record, 0).unwrap(),
                kind: rd32(record, 4).unwrap(),
                location: rd32(record, 8).unwrap(),
            };
        }
        Ok(ConnectorData {
            flags: rd32(reply, 8).unwrap(),
            ddc_partners: rd32(reply, 12).unwrap(),
            platform: rd32(reply, 68).unwrap(),
            entries, count,
        })
    }
}
