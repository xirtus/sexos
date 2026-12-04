// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Pure HDMI 2.0 SCDC TMDS-config planning. This module performs no DDC I/O.
//! The x17 v290 GA104 read diagnostic correlated the active EDID to NV40_I2C
//! port 5 and read TMDS_CONFIG. Sink writes still require a separate trial.
use crate::Error;
use sex_kms::{edid::Edid, mode::cta_vic};

/// R535.113.01 `NV2080_CTRL_I2C_RW_REG_PARAMS` byte layout.
// 273 bytes of fields followed by three bytes of C ABI tail padding.
pub const RM_I2C_RW_REG_BYTES: usize = 276;
pub const RM_I2C_READ_REG: u32 = 0x2080_0603;
/// R535.113.01 cl402c.h / ctrl402c.h: the Linux driver allocates this
/// object under NV20_SUBDEVICE_0 before exposing physical I2C adapters.
pub const NV40_I2C_CLASS: u32 = 0x402c;
pub const NV402C_GET_PORT_INFO: u32 = 0x402c_0101;
pub const NV402C_I2C_TRANSACTION: u32 = 0x402c_0105;
pub const NV402C_SMBUS_BYTE_RW: u32 = 4;
/// Compiler-checked against R535.113.01 `NV402C_CTRL_I2C_TRANSACTION_PARAMS`.
pub const NV402C_TRANSACTION_BYTES: usize = 96;
pub const NV402C_PORTS: usize = 16;
pub const NV402C_PORT_INFO_SENTINEL: [u8; NV402C_PORTS] = [0xa5; NV402C_PORTS];
pub const NV402C_PORT_IMPLEMENTED: u8 = 1;
pub const NV402C_PORT_DCB_DECLARED: u8 = 2;
pub const NV402C_PORT_DDC_CHANNEL: u8 = 4;
pub const NV402C_PORT_VALID: u8 = 16;

/// Reject a successful RM control that merely echoes its output buffer.
pub fn nv402c_port_info(reply: &[u8]) -> Result<[u8; NV402C_PORTS], Error> {
    let info: [u8; NV402C_PORTS] = reply.try_into()
        .map_err(|_| Error::Gsp("invalid NV402C port-info reply size"))?;
    if info == NV402C_PORT_INFO_SENTINEL {
        return Err(Error::Gsp("NV402C port-info output untouched"));
    }
    if info.iter().any(|flags| flags & !0x1f != 0) {
        return Err(Error::Gsp("invalid NV402C port flags"));
    }
    Ok(info)
}

/// Inline, pointer-free SMBus read. R535's Linux path sends wire-format
/// addresses (`addr << 1`); zero flags select 7-bit, 100 kHz, normal mode.
pub fn nv402c_byte_read_request(port: u8, slave7: u8, register: u8) -> Result<[u8; NV402C_TRANSACTION_BYTES], Error> {
    if usize::from(port) >= NV402C_PORTS || slave7 > 0x7f {
        return Err(Error::Gsp("NV402C byte read address outside public ABI"));
    }
    let mut params = [0; NV402C_TRANSACTION_BYTES];
    params[0] = port;
    params[8..10].copy_from_slice(&(u16::from(slave7) << 1).to_le_bytes());
    params[12..16].copy_from_slice(&NV402C_SMBUS_BYTE_RW.to_le_bytes());
    // `transData.smbusByteData.bWrite` at offset 16 remains false.
    params[17] = register;
    params[18] = 0xa5; // output poison; an unchanged successful reply is not evidence.
    Ok(params)
}

pub fn nv402c_byte_read_reply(request: &[u8; NV402C_TRANSACTION_BYTES], reply: &[u8]) -> Result<u8, Error> {
    if reply.len() != NV402C_TRANSACTION_BYTES || reply[..18] != request[..18]
        || reply[19..] != request[19..]
    {
        return Err(Error::Gsp("uncorrelated NV402C byte-read reply"));
    }
    if reply[18] == request[18] {
        return Err(Error::Gsp("NV402C byte-read output untouched"));
    }
    Ok(reply[18])
}

/// The only I2C write exposed here: SCDC TMDS_CONFIG on a DDC port
/// already correlated to the active display EDID. RM's successful control
/// reply is not treated as proof; the caller must read the byte back.
pub fn nv402c_tmds_config_write_request(port: u8, value: u8)
    -> Result<[u8; NV402C_TRANSACTION_BYTES], Error>
{
    let mut params = nv402c_byte_read_request(port, I2C_ADDRESS, TMDS_CONFIG)?;
    params[16] = 1; // NvBool bWrite, R535 SMBUS_BYTE_RW inline union.
    params[18] = value;
    Ok(params)
}

pub fn nv402c_tmds_config_write_reply(
    request: &[u8; NV402C_TRANSACTION_BYTES], reply: &[u8],
) -> Result<(), Error> {
    if reply.len() != NV402C_TRANSACTION_BYTES || reply[..18] != request[..18]
        || reply[19..] != request[19..]
    {
        return Err(Error::Gsp("uncorrelated NV402C TMDS_CONFIG write reply"));
    }
    Ok(())
}

/// Apply the rollback barrier to every check after sink setup but
/// before the first display UPDATE. A failed restore takes precedence because
/// the sink state is then unknown. Do not use this after an UPDATE is kicked.
pub fn pre_publish_or_restore<T>(
    checked: Result<T, Error>, restore: impl FnOnce() -> Result<(), Error>,
) -> Result<T, Error> {
    match checked {
        Ok(value) => Ok(value),
        Err(error) => {
            restore().map_err(|_| Error::Gsp("HDMI pre-publish failed and sink restore unverified"))?;
            Err(error)
        }
    }
}
/// `NV2080_CTRL_I2C_MAX_REG_LEN` in R535.113.01 ctrl2080i2c.h.
pub const RM_I2C_MAX_REG_LEN: u8 = 8;
const RM_I2C_READ_SENTINEL: [u8; RM_I2C_MAX_REG_LEN as usize] =
    [0x5a, 0xa5, 0x3c, 0xc3, 0x69, 0x96, 0x0f, 0xf0];
/// Public R535 I2C port namespace. Port zero is the dynamic selector and is
/// deliberately excluded from discovery because it cannot identify a bus.
pub const RM_I2C_FIRST_PORT: u32 = 1;
pub const RM_I2C_LAST_PORT: u32 = 0x10;

/// Bounded wire evidence for one READ_REG exchange. The register payload
/// starts at parameter offset 18 and is deliberately never retained here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RmI2cReadTelemetry {
    pub request_control: [u8; 24],
    pub reply_control: [u8; 24],
    pub request_prefix: [u8; 18],
    pub reply_prefix: [u8; 18],
    pub reply_len: u16,
    pub reply_control_bytes: u8,
    pub reply_prefix_bytes: u8,
    pub reply_payload_changed: bool,
}

impl RmI2cReadTelemetry {
    pub fn structural_change_mask(&self) -> u16 {
        (4..18).fold(0, |mask, offset| {
            mask | (u16::from(self.request_prefix[offset] != self.reply_prefix[offset]) << (offset - 4))
        })
    }
}

/// Address conventions seen at the public RM boundary. Discovery must prove
/// one convention by matching EDID bytes before using it for SCDC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RmI2cAddress { SevenBit, Wire }

impl RmI2cAddress {
    pub const fn encode(self, address: u8) -> u32 {
        match self { Self::SevenBit => address as u32, Self::Wire => (address as u32) << 1 }
    }
}

pub fn rm_i2c_read_params(port: u32, address: u32, register: u8, bytes: u8)
    -> Result<[u8; RM_I2C_RW_REG_BYTES], Error>
{
    if !(RM_I2C_FIRST_PORT..=RM_I2C_LAST_PORT).contains(&port)
        || bytes == 0 || bytes > RM_I2C_MAX_REG_LEN
    {
        return Err(Error::Gsp("invalid bounded R535 I2C read"));
    }
    let mut params = [0; RM_I2C_RW_REG_BYTES];
    params[4..8].copy_from_slice(&port.to_le_bytes());
    params[12..16].copy_from_slice(&address.to_le_bytes());
    params[16] = register;
    params[17] = bytes;
    params[18..18 + usize::from(bytes)]
        .copy_from_slice(&RM_I2C_READ_SENTINEL[..usize::from(bytes)]);
    Ok(params)
}

/// Assemble the identity only after both source-sized register reads complete.
pub fn edid_identity(first: &[u8], second: &[u8]) -> Result<[u8; 16], Error> {
    if first.len() != usize::from(RM_I2C_MAX_REG_LEN)
        || second.len() != usize::from(RM_I2C_MAX_REG_LEN)
    {
        return Err(Error::Gsp("incomplete two-part R535 EDID identity"));
    }
    let mut identity = [0; 16];
    identity[..8].copy_from_slice(first);
    identity[8..].copy_from_slice(second);
    Ok(identity)
}

/// Redacted classification of a returned EDID identity. Hashes permit
/// equality comparisons between candidates without retaining or printing
/// vendor, product, or serial bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EdidIdentitySummary {
    pub fnv64: u64,
    pub first_fnv64: u64,
    pub second_fnv64: u64,
    pub header: bool,
    pub all_zero: bool,
    pub repeated_chunk: bool,
}

pub fn edid_identity_summary(identity: &[u8; 16]) -> EdidIdentitySummary {
    fn fnv64(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
        })
    }
    EdidIdentitySummary {
        fnv64: fnv64(identity),
        first_fnv64: fnv64(&identity[..8]),
        second_fnv64: fnv64(&identity[8..]),
        header: identity[..8] == [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00],
        all_zero: identity.iter().all(|&byte| byte == 0),
        repeated_chunk: identity[..8] == identity[8..],
    }
}

pub fn rm_i2c_read_reply<'a>(request: &[u8; RM_I2C_RW_REG_BYTES], reply: &'a [u8])
    -> Result<&'a [u8], Error>
{
    if reply.len() != request.len() || reply[4..17] != request[4..17] {
        return Err(Error::Gsp("uncorrelated R535 I2C read reply"));
    }
    if reply[17] != request[17] {
        return Err(Error::Gsp("changed R535 I2C register request size"));
    }
    let size = usize::from(request[17]);
    let data = reply.get(18..18 + size).ok_or(Error::Gsp("short R535 I2C register reply"))?;
    if data == &request[18..18 + size] {
        return Err(Error::Gsp("R535 I2C read returned untouched buffer"));
    }
    Ok(data)
}

/// Linux DRM's SCDC I2C slave and TMDS_CONFIG register.
pub const I2C_ADDRESS: u8 = 0x54;
pub const TMDS_CONFIG: u8 = 0x20;
pub const SCRAMBLER_STATUS: u8 = 0x21;
/// Sink clock-detect and three TMDS channel-lock status bits.
pub const STATUS_FLAGS_0: u8 = 0x40;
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
    verify_tmds_config_readback(plan.requested, observed)
}

/// For plain 1080p/4K30 TMDS, clear scrambling and the 1:40 ratio left by
/// any prior high-rate owner while preserving every unrelated SCDC bit.
pub const fn plain_tmds_config(current: u8) -> u8 {
    current & !(SCRAMBLING_ENABLE | CLOCK_RATIO_BY_40)
}

pub fn verify_tmds_config_readback(requested: u8, observed: u8) -> Result<(), Error> {
    if observed != requested { return Err(Error::Gsp("SCDC TMDS_CONFIG readback mismatch")); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sex_kms::edid::HdmiForumCaps;

    #[test]
    fn r535_read_reg_layout_and_correlation() {
        let request = rm_i2c_read_params(5, 0x50, 0, 8).unwrap();
        assert_eq!(request.len(), 276);
        assert_eq!(&request[273..], &[0; 3]);
        assert_eq!(&request[4..8], &5u32.to_le_bytes());
        assert_eq!(&request[12..16], &0x50u32.to_le_bytes());
        assert_eq!(&request[16..18], &[0, 8]);
        let mut reply = request;
        reply[0..4].copy_from_slice(&7u32.to_le_bytes());
        assert_eq!(&request[18..26], &RM_I2C_READ_SENTINEL);
        reply[18..26].copy_from_slice(b"01234567");
        assert_eq!(rm_i2c_read_reply(&request, &reply).unwrap(), b"01234567");
        reply[4] ^= 1;
        assert!(rm_i2c_read_reply(&request, &reply).is_err());
        assert!(rm_i2c_read_params(0, 0x50, 0, 1).is_err());
        assert!(rm_i2c_read_params(5, 0x50, 0, 9).is_err());
    }

    #[test]
    fn rejects_changed_size_and_untouched_read_buffer() {
        let request = rm_i2c_read_params(5, 0x50, 0, 8).unwrap();
        let mut reply = request;
        assert!(rm_i2c_read_reply(&request, &reply).is_err());
        reply[17] = 0;
        assert!(rm_i2c_read_reply(&request, &reply).is_err());
        reply[17] = 4;
        assert!(rm_i2c_read_reply(&request, &reply).is_err());
        reply[17] = 8;
        reply[18..26].copy_from_slice(b"01234567");
        assert_eq!(rm_i2c_read_reply(&request, &reply).unwrap(), b"01234567");
        reply[17] = 9;
        assert!(rm_i2c_read_reply(&request, &reply).is_err());
    }

    #[test]
    fn redacted_edid_summary_classifies_without_bytes() {
        let identity = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00,
            0x1e, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00];
        let summary = edid_identity_summary(&identity);
        assert!(summary.header);
        assert!(!summary.all_zero);
        assert!(!summary.repeated_chunk);
        assert_eq!(summary.fnv64, 0xef74_74be_42c1_85ff);
        assert_ne!(summary.first_fnv64, summary.second_fnv64);
        assert!(edid_identity_summary(&[0; 16]).all_zero);
    }

    #[test]
    fn edid_identity_requires_both_complete_chunks() {
        assert_eq!(edid_identity(b"01234567", b"89abcdef").unwrap(), *b"0123456789abcdef");
        assert!(edid_identity(b"01234567", b"").is_err());
        assert!(edid_identity(b"", b"89abcdef").is_err());
    }

    #[test]
    fn telemetry_redacts_data_and_reports_structural_offsets() {
        let mut telemetry = RmI2cReadTelemetry::default();
        telemetry.request_prefix[4] = 5;
        telemetry.reply_prefix[4] = 6;
        telemetry.request_prefix[17] = 16;
        telemetry.reply_prefix[17] = 8;
        assert_eq!(telemetry.structural_change_mask(), (1 << 0) | (1 << 13));
        assert_eq!(core::mem::size_of::<RmI2cReadTelemetry>(), 90);
    }

    #[test]
    fn nv402c_inventory_rejects_untouched_and_invalid_replies() {
        assert!(nv402c_port_info(&NV402C_PORT_INFO_SENTINEL).is_err());
        assert!(nv402c_port_info(&[0; NV402C_PORTS - 1]).is_err());
        let mut info = [0u8; NV402C_PORTS];
        info[3] = 0x80;
        assert!(nv402c_port_info(&info).is_err());
    }

    #[test]
    fn nv402c_inventory_preserves_ddc_flags_by_zero_based_port() {
        let mut info = [0u8; NV402C_PORTS];
        info[4] = NV402C_PORT_IMPLEMENTED | NV402C_PORT_DCB_DECLARED
            | NV402C_PORT_DDC_CHANNEL | NV402C_PORT_VALID;
        assert_eq!(nv402c_port_info(&info).unwrap(), info);
    }

    #[test]
    fn nv402c_byte_read_matches_r535_c_layout_and_rejects_echo() {
        let request = nv402c_byte_read_request(4, I2C_ADDRESS, TMDS_CONFIG).unwrap();
        assert_eq!(request.len(), 96);
        assert_eq!(request[0], 4);
        assert_eq!(&request[4..8], &[0; 4]);
        assert_eq!(&request[8..10], &[0xa8, 0]);
        assert_eq!(&request[12..16], &[4, 0, 0, 0]);
        assert_eq!(&request[16..19], &[0, TMDS_CONFIG, 0xa5]);
        assert!(nv402c_byte_read_reply(&request, &request).is_err());
        let mut reply = request;
        reply[18] = 0x03;
        assert_eq!(nv402c_byte_read_reply(&request, &reply), Ok(3));
        reply[16] = 1; // a reply that changed the write direction is invalid
        assert!(nv402c_byte_read_reply(&request, &reply).is_err());
    }

    #[test]
    fn nv402c_tmds_write_is_one_inline_scdc_byte() {
        let request = nv402c_tmds_config_write_request(5, 3).unwrap();
        assert_eq!(request.len(), NV402C_TRANSACTION_BYTES);
        assert_eq!(&request[..19], &[5, 0, 0, 0, 0, 0, 0, 0, 0xa8, 0, 0, 0,
            4, 0, 0, 0, 1, TMDS_CONFIG, 3]);
        assert!(request[19..].iter().all(|&byte| byte == 0));
        assert_eq!(nv402c_tmds_config_write_reply(&request, &request), Ok(()));
        let mut unrelated = request;
        unrelated[8] = 0xa0;
        assert!(nv402c_tmds_config_write_reply(&request, &unrelated).is_err());
    }

    #[test]
    fn every_pre_publish_error_restores_and_restore_failure_takes_precedence() {
        use core::cell::Cell;
        // These are the fallible checks after stage_acquired and before the
        // first owner UPDATE in hdmi_prepare.
        for stage in ["events_after_stage", "raw_push", "edid_snapshot",
            "events_before_publish", "scdc_pre_publish_read", "scdc_pre_publish_mismatch"] {
            let restores = Cell::new(0);
            let original = Error::Gsp(stage);
            let result = pre_publish_or_restore::<()>(Err(original), || {
                restores.set(restores.get() + 1);
                Ok(())
            });
            assert!(matches!(result, Err(Error::Gsp(s)) if s == stage));
            assert_eq!(restores.get(), 1, "{stage}");
        }
        let restores = Cell::new(0);
        assert_eq!(pre_publish_or_restore(Ok(7), || {
            restores.set(restores.get() + 1); Ok(())
        }).unwrap(), 7);
        assert_eq!(restores.get(), 0);
        assert!(matches!(pre_publish_or_restore::<()>(Err(Error::Gsp("snapshot")),
            || Err(Error::Gsp("restore"))),
            Err(Error::Gsp("HDMI pre-publish failed and sink restore unverified"))));
    }

    #[test]
    fn plain_tmds_clears_only_high_rate_bits_and_checks_exact_readback() {
        assert_eq!(plain_tmds_config(0x03), 0x00);
        assert_eq!(plain_tmds_config(0xa3), 0xa0);
        assert_eq!(plain_tmds_config(0xa0), 0xa0);
        assert_eq!(verify_tmds_config_readback(0xa0, 0xa0), Ok(()));
        assert!(verify_tmds_config_readback(0xa0, 0xa1).is_err());
    }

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
