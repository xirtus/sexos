// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Pure HDMI 2.0 SCDC TMDS-config planning. This module performs no DDC I/O.
//! The x17 GA104 driver has no validated sink-side I2C backend yet.
use crate::Error;
use sex_kms::{edid::Edid, mode::cta_vic};

/// Linux DRM's SCDC I2C slave and TMDS_CONFIG register.
pub const I2C_ADDRESS: u8 = 0x54;
pub const TMDS_CONFIG: u8 = 0x20;
pub const SCRAMBLER_STATUS: u8 = 0x21;
pub const SCRAMBLING_ENABLE: u8 = 1;
pub const CLOCK_RATIO_BY_40: u8 = 2;

/// One 4K60 sink register write requested only after a separate DDC read.
/// A future DDC backend must write this value, read TMDS_CONFIG again, and
/// call `verify_high_tmds_readback` before enabling the R535 source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TmdsConfigPlan {
    pub previous: u8,
    pub requested: u8,
}

/// Preserve every unrelated SCDC bit and set scrambling plus the 1/40 clock
/// ratio for a sink that explicitly advertises 3840x2160@60 and 594 MHz.
pub fn plan_lg_4k60(edid: &Edid, current: u8) -> Result<TmdsConfigPlan, Error> {
    let mode = cta_vic(97).ok_or(Error::Gsp("missing CTA 4K60 timing"))?;
    let caps = edid
        .hdmi_forum
        .ok_or(Error::Gsp("HDMI Forum SCDC absent"))?;
    if !edid.digital
        || !edid.hdmi
        || !caps.scdc
        || !caps.scrambling
        || !edid
            .modes
            .iter()
            .any(|candidate| candidate.same_timing(&mode))
        || edid
            .max_tmds_clock_khz
            .is_none_or(|maximum| maximum < mode.clock_khz)
    {
        return Err(Error::Gsp(
            "sink does not qualify for 594 MHz scrambled TMDS",
        ));
    }
    Ok(TmdsConfigPlan {
        previous: current,
        requested: current | SCRAMBLING_ENABLE | CLOCK_RATIO_BY_40,
    })
}

/// Verify the exact requested register value after the future DDC write.
/// SCDC SCRAMBLER_STATUS is a separate post-link observation, not this gate.
pub fn verify_high_tmds_readback(plan: TmdsConfigPlan, observed: u8) -> Result<(), Error> {
    if observed != plan.requested {
        return Err(Error::Gsp("SCDC TMDS_CONFIG readback mismatch"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sex_kms::edid::HdmiForumCaps;

    fn sink() -> Edid {
        let mut edid = Edid {
            digital: true,
            hdmi: true,
            max_tmds_clock_khz: Some(600_000),
            hdmi_forum: Some(HdmiForumCaps {
                scdc: true,
                scrambling: true,
                ..HdmiForumCaps::default()
            }),
            ..Edid::default()
        };
        edid.modes.push(cta_vic(97).unwrap());
        edid
    }

    #[test]
    fn preserves_unrelated_bits_and_requires_exact_readback() {
        let plan = plan_lg_4k60(&sink(), 0xa0).unwrap();
        assert_eq!(
            plan,
            TmdsConfigPlan {
                previous: 0xa0,
                requested: 0xa3
            }
        );
        assert_eq!(verify_high_tmds_readback(plan, 0xa3), Ok(()));
        assert!(verify_high_tmds_readback(plan, 0xa2).is_err());
    }

    #[test]
    fn rejects_missing_mode_scdc_or_clock_capability() {
        let mut edid = sink();
        edid.hdmi_forum.as_mut().unwrap().scdc = false;
        assert!(plan_lg_4k60(&edid, 0).is_err());
        edid = sink();
        edid.max_tmds_clock_khz = Some(340_000);
        assert!(plan_lg_4k60(&edid, 0).is_err());
        edid = sink();
        edid.modes.clear();
        assert!(plan_lg_4k60(&edid, 0).is_err());
    }
}
