// SPDX-License-Identifier: GPL-3.0-only
//! Read-only x17 DDC-port discovery and SCDC register observation.

use sex_gpu_nv::{chip::Chip, hdmi_diagnostic::HdmiInventory, rm::Session,
    scdc::{self, RmI2cAddress, RmI2cReadTelemetry}, vbios::Vbios, Error};
use sex_pdx::serial_record as log;
use super::{Bar0, Tsc};

const LABEL: &str = "[nvidia.scdc.readback]";
const EDID_ADDRESS: u8 = 0x50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Bus { port: u32, address: RmI2cAddress }

pub(super) fn probe(session: &mut Session<'_, '_>, bar0: &mut Bar0, chip: Chip, rom: &[u8]) -> ! {
    match run(session, bar0, chip, rom) {
        Ok((bus, value)) => log!("{} complete port={:#x} address={:?} tmds_config={:#04x} writes=0",
            LABEL, bus.port, bus.address, value),
        Err(error) => log!("{} stopped reason={:?} writes=0", LABEL, error),
    }
    super::park()
}

fn run(session: &mut Session<'_, '_>, bar0: &mut Bar0, chip: Chip, rom: &[u8])
    -> Result<(Bus, u8), Error>
{
    if chip.chipset != 0x174 || session.first_fault().is_some() {
        return Err(Error::Gsp("SCDC readback requires fault-free GA104 GSP-RM"));
    }
    let topology = Vbios::parse(rom)?.digital_topology()?;
    let mut paths = topology.paths.iter().copied().filter(|path| path.is_hdmi_tmds());
    let path = paths.next().ok_or(Error::Gsp("no physical HDMI TMDS path"))?;
    if paths.next().is_some() { return Err(Error::Gsp("ambiguous physical HDMI TMDS paths")); }
    if path.hpd_gpio.and_then(|gpio| gpio.sample_ga104(bar0).asserted) != Some(true) {
        return Err(Error::Gsp("powered HDMI sink not asserted"));
    }

    let mut inventory = HdmiInventory::default();
    let monitor = inventory.probe(session, bar0, &mut Tsc, path, |connection| {
        log!("{} connection={:?}", LABEL, connection);
    })?.ok_or(Error::Gsp("HDMI monitor disconnected during DDC discovery"))?;
    log!("{} target display={:#x} dcb_edid={} edid_fnv64={:016x}",
        LABEL, monitor.display_id, path.edid_port, monitor.edid_fingerprint);

    let mut matched = None;
    for port in scdc::RM_I2C_FIRST_PORT..=scdc::RM_I2C_LAST_PORT {
        for address in [RmI2cAddress::SevenBit, RmI2cAddress::Wire] {
            let mut prefix = [0; 16];
            let mut telemetry = RmI2cReadTelemetry::default();
            match session.i2c_read_register_observed(bar0, &mut Tsc, port,
                address.encode(EDID_ADDRESS), 0, &mut prefix, &mut telemetry)
            {
                Ok(16) if prefix == monitor.edid_prefix => {
                    let candidate = Bus { port, address };
                    log!("{} edid_match port={:#x} address={:?}", LABEL, port, address);
                    if matched.replace(candidate).is_some() {
                        return Err(Error::Gsp("ambiguous R535 I2C ports match HDMI EDID"));
                    }
                }
                Ok(count) => log!("{} candidate_miss port={:#x} address={:?} returned_count={}",
                    LABEL, port, address, count),
                Err(Error::Rm { .. }) => {}
                Err(error) => {
                    log!("{} codec_error port={:#x} address={:?} change_mask={:#06x} telemetry={:?}",
                        LABEL, port, address, telemetry.structural_change_mask(), telemetry);
                    return Err(error);
                }
            }
        }
    }
    let bus = matched.ok_or(Error::Gsp("no R535 I2C port matches HDMI EDID"))?;
    let mut prefix = [0; 16];
    let count = session.i2c_read_register(bar0, &mut Tsc, bus.port,
        bus.address.encode(EDID_ADDRESS), 0, &mut prefix)?;
    if count != prefix.len() {
        log!("{} recheck_count_mismatch returned_count={} expected={}", LABEL, count, prefix.len());
        return Err(Error::Gsp("short HDMI EDID identity recheck"));
    }
    if prefix != monitor.edid_prefix {
        return Err(Error::Gsp("HDMI EDID changed after R535 I2C discovery"));
    }
    if path.hpd_gpio.and_then(|gpio| gpio.sample_ga104(bar0).asserted) != Some(true) {
        return Err(Error::Gsp("HDMI HPD lost before SCDC readback"));
    }
    let mut value = [0];
    let count = session.i2c_read_register(bar0, &mut Tsc, bus.port,
        bus.address.encode(scdc::I2C_ADDRESS), scdc::TMDS_CONFIG, &mut value)?;
    if count != value.len() {
        log!("{} scdc_count_mismatch returned_count={} expected={}", LABEL, count, value.len());
        return Err(Error::Gsp("short SCDC TMDS_CONFIG readback"));
    }
    Ok((bus, value[0]))
}
