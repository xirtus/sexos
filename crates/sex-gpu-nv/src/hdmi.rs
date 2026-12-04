// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! R535 single-link TMDS fragments for an exclusively acquired, initially
//! unbound SOR and a progressive RGB 8-bpc sink. No I/O or channel submission.
use crate::{scanout::{HdmiMode, Method}, sor, wr32, Error};

pub const SET_HDMI_ENABLE: u32 = 0x730273;
pub const SET_HDMI_SINK_CAPS: u32 = 0x730293;
/// NV0073_CTRL_CMD_DFP_SET_ELD_AUDIO_CAPS, pinned R535.113.01 public ABI.
pub const SET_ELD_AUDIO_CAPS: u32 = 0x731144;
/// NV0073_CTRL_CMD_DFP_SET_AUDIO_ENABLE, pinned R535.113.01 public ABI.
pub const SET_AUDIO_ENABLE: u32 = 0x731150;

/// NV0073_CTRL_DFP_SET_AUDIO_ENABLE_PARAMS is three little-endian NvU32 words
/// (`NvBool` occupies the low byte of the final word in this ABI).
pub fn audio_enable_control(display: u32, enable: bool) -> Result<[u8; 12], Error> {
    if !display.is_power_of_two() { return Err(Error::Gsp("audio enable requires one active display")); }
    let mut params = [0u8; 12];
    wr32(&mut params, 4, display);
    wr32(&mut params, 8, u32::from(enable));
    Ok(params)
}

/// Build the fixed 120-byte R535 ELD publication for one active display/head.
/// The baseline advertises the HDMI-required 2-channel 32/44.1/48-kHz LPCM.
pub fn eld_audio_caps_control(display: u32, head: u8, edid: &sex_kms::edid::Edid)
    -> Result<[u8; 120], Error>
{
    if !display.is_power_of_two() || head >= 4 || !edid.hdmi || !edid.audio {
        return Err(Error::Gsp("ELD requires one active audio-capable HDMI display"));
    }
    let mut eld = [0u8; 96];
    let name = edid.name.as_bytes();
    let name_len = name.len().min(16);
    let eld_len = 20 + name_len + 3;
    eld[0] = 2 << 3;
    eld[2] = ((eld_len - 4 + 3) / 4) as u8;
    eld[4] = name_len as u8;
    eld[5] = 1 << 4; // one SAD, HDMI connection type
    let letter = |b: u8| u16::from(b.saturating_sub(b'A') + 1) & 0x1f;
    let manufacturer = letter(edid.vendor[0]) << 10 | letter(edid.vendor[1]) << 5
        | letter(edid.vendor[2]);
    eld[16..18].copy_from_slice(&manufacturer.to_be_bytes());
    eld[18..20].copy_from_slice(&edid.product.to_le_bytes());
    eld[20..20 + name_len].copy_from_slice(&name[..name_len]);
    eld[20 + name_len..eld_len].copy_from_slice(&[0x09, 0x07, 0x01]);
    let mut params = [0u8; 120];
    wr32(&mut params, 4, display);
    wr32(&mut params, 8, eld_len as u32);
    params[12..12 + eld_len].copy_from_slice(&eld[..eld_len]);
    wr32(&mut params, 108, 3); // R535 CEA code: 48.0 kHz maximum
    wr32(&mut params, 112, 3); // PD=1, ELDV=1
    wr32(&mut params, 116, u32::from(head));
    Ok(params)
}

#[derive(Clone, Copy)]
pub struct SinkCaps {
    pub scdc: bool,
    pub scrambling: bool,
    pub scramble_low_rates: bool,
}

pub struct HdmiFragments {
    /// Issue ENABLE then SINK_CAPS. Confirm each RM reply before proceeding.
    pub controls: [(u32, [u8; 12]); 2],
    /// Stage after configuring HDMI controls, before the interlocked update.
    pub core: [Method; 2],
}

/// Assignment params must come from a successful correlated nonzero-ID
/// DFP_ASSIGN_SOR. Supply the acquired link, current head presence, and sink
/// capabilities from the same connection. The caller verifies timing, HDMI
/// sink identity and exclusive ownership separately.
pub fn vic16_fragments(
    assignment: &[u8],
    display: u32,
    excluded: u8,
    link: u8,
    head: u8,
    present_heads: u8,
    caps: SinkCaps,
) -> Result<HdmiFragments, Error> {
    single_link_fragments(assignment, display, excluded, link, head, present_heads, caps)
}

pub(crate) fn single_link_fragments(
    assignment: &[u8],
    display: u32,
    excluded: u8,
    link: u8,
    head: u8,
    present_heads: u8,
    caps: SinkCaps,
) -> Result<HdmiFragments, Error> {
    let sor_id = sor::assigned_external(assignment, display, excluded)?;
    if head >= 4 || present_heads & (1 << head) == 0 {
        return Err(Error::Gsp("unavailable HDMI head"));
    }
    // dispnv50 selects single TMDS A when link bit 0 is present, else B.
    let protocol = match link {
        1 | 3 => 1,
        2 => 2,
        _ => return Err(Error::Gsp("missing acquired TMDS link")),
    };
    if (!caps.scdc && caps.scrambling) || (!caps.scrambling && caps.scramble_low_rates) {
        return Err(Error::Gsp("inconsistent HDMI sink caps"));
    }
    let mut enable = [0; 12];
    wr32(&mut enable, 4, display);
    enable[8] = 1;
    let mut sink = [0; 12];
    wr32(&mut sink, 4, display);
    wr32(
        &mut sink,
        8,
        u32::from(caps.scrambling)
            | (u32::from(caps.scramble_low_rates) << 1)
            | (u32::from(caps.scdc) << 2),
    );
    Ok(HdmiFragments {
        controls: [(SET_HDMI_ENABLE, enable), (SET_HDMI_SINK_CAPS, sink)],
        core: [
            Method(0x2020 + 0x400 * u32::from(head), display),
            Method(
                0x0300 + 0x20 * u32::from(sor_id),
                (protocol << 8) | (1 << head),
            ),
        ],
    })
}

pub const SET_OD_PACKET: u32 = 0x730288;

/// R535 nvkms-hdmi sends GCP AVMUTE-disable after the modeset. The R535
/// HDMI packet library treats PB0=0x10 as the point at which it calls
/// SPECIFIC_CTRL_HDMI (0x730274) to turn on HDMI data islands.
pub fn gcp_unmute_control(display: u32) -> Result<[u8; 60], Error> {
    if !display.is_power_of_two() {
        return Err(Error::Gsp("expected a single active HDMI display"));
    }
    let mut params = [0u8; 60];
    wr32(&mut params, 4, display);
    wr32(&mut params, 8, 1); // transmit every VBLANK
    wr32(&mut params, 12, 10);
    params[21..31].copy_from_slice(&[0x03, 0, 0, 0x10, 0, 0, 0, 0, 0, 0]);
    Ok(params)
}

/// AVI v2 for an initial, progressive 16:9 CTA mode with RGB888. This matches
/// Nouveau's full RGB range request and DRM's sink-dependent Q/YQ fields.
/// The caller must establish the two capabilities from the connected sink.
/// These CTA modes require no HDMI-VIC or stereo vendor packet.
fn avi(mode: HdmiMode, rgb_quant_selectable: bool, hdmi2_sink: bool) -> [u8; 17] {
    let mut packet = [0u8; 17];
    packet[..3].copy_from_slice(&[0x82, 2, 13]);
    packet[4] = 0x12; // active-format information present, underscan, RGB
    packet[5] = 0x28; // 16:9, active aspect same as picture
    packet[6] = if rgb_quant_selectable { 2 << 2 } else { 0 };
    packet[7] = mode as u8;
    packet[8] = u8::from(hdmi2_sink) << 6;
    packet[3] = 0u8.wrapping_sub(packet.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)));
    packet
}

pub fn vic16_avi(rgb_quant_selectable: bool, hdmi2_sink: bool) -> [u8; 17] {
    avi(HdmiMode::P1080p60, rgb_quant_selectable, hdmi2_sink)
}

/// NV0073_CTRL_SPECIFIC_SET_OD_PACKET_PARAMS for an already active display.
/// R535 documents AVI after modeset and before GCP AVMute disable. Use the
/// active head derived from displayId, continuous transmission at VBLANK.
pub(crate) fn avi_control(
    mode: HdmiMode,
    display: u32,
    rgb_quant_selectable: bool,
    hdmi2_sink: bool,
) -> Result<[u8; 60], Error> {
    if !display.is_power_of_two() {
        return Err(Error::Gsp("expected a single active HDMI display"));
    }
    let packet = avi(mode, rgb_quant_selectable, hdmi2_sink);
    let mut params = [0u8; 60];
    wr32(&mut params, 4, display);
    wr32(&mut params, 8, 1);
    wr32(&mut params, 12, packet.len() as u32);
    // R535 NvBool is one byte; aPacket immediately follows it at byte 21.
    // The three bytes of C padding are at the end of the 60-byte struct.
    params[21..21 + packet.len()].copy_from_slice(&packet);
    Ok(params)
}

pub fn vic16_avi_control(
    display: u32,
    rgb_quant_selectable: bool,
    hdmi2_sink: bool,
) -> Result<[u8; 60], Error> {
    avi_control(HdmiMode::P1080p60, display, rgb_quant_selectable, hdmi2_sink)
}

#[cfg(test)]
mod gcp_tests {
    use super::*;

    #[test]
    fn r535_gcp_unmute_uses_pinned_packet_abi() {
        let params = gcp_unmute_control(0x1000).unwrap();
        assert_eq!(&params[..21], &[
            0, 0, 0, 0, 0, 0x10, 0, 0, 1, 0, 0, 0, 10, 0, 0, 0,
            0, 0, 0, 0, 0,
        ]);
        assert_eq!(&params[21..31], &[0x03, 0, 0, 0x10, 0, 0, 0, 0, 0, 0]);
        assert!(params[31..].iter().all(|&v| v == 0));
        assert!(gcp_unmute_control(0).is_err());
        assert!(gcp_unmute_control(3).is_err());
    }
}

#[cfg(test)]
mod eld_tests {
    use super::*;
    #[test]
    fn r535_eld_maps_active_head_and_hdmi_baseline_audio() {
        let edid = sex_kms::edid::Edid { hdmi: true, audio: true, name: "LG TV".into(),
            vendor: *b"GSM", product: 0x1234, ..Default::default() };
        let p = eld_audio_caps_control(0x1000, 0, &edid).unwrap();
        assert_eq!(&p[..12], &[0,0,0,0, 0,0x10,0,0, 28,0,0,0]);
        assert_eq!(&p[32..37], b"LG TV");
        assert_eq!(&p[37..40], &[0x09, 0x07, 0x01]);
        assert_eq!(&p[108..120], &[3,0,0,0, 3,0,0,0, 0,0,0,0]);
    }

    #[test]
    fn r535_audio_enable_uses_documented_dfp_abi() {
        assert_eq!(audio_enable_control(0x1000, true).unwrap(),
            [0,0,0,0, 0,0x10,0,0, 1,0,0,0]);
        assert!(audio_enable_control(0x3000, true).is_err());
    }
}
