// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! R535 single-link TMDS fragments for an exclusively acquired, initially
//! unbound SOR and one CTA VIC 16 RGB 8-bpc sink. No I/O or channel submission.
use crate::{scanout::Method, sor, wr32, Error};

pub const SET_HDMI_ENABLE: u32 = 0x730273;
pub const SET_HDMI_SINK_CAPS: u32 = 0x730293;

#[derive(Clone, Copy)]
pub struct SinkCaps {
    pub scdc: bool,
    pub scrambling: bool,
    pub scramble_low_rates: bool,
}

pub struct HdmiFragments {
    /// Issue ENABLE then SINK_CAPS. Confirm each RM reply before proceeding.
    pub controls: [(u32, [u8; 12]); 2],
    /// Stage after configuring HDMI infoframes, before the interlocked update.
    pub core: [Method; 2],
}

/// Assignment params must come from a successful correlated nonzero-ID
/// DFP_ASSIGN_SOR. Supply the acquired link, current head presence, and sink
/// capabilities from the same connection. The caller verifies VIC 16, HDMI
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
