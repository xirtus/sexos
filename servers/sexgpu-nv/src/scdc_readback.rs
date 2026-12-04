// SPDX-License-Identifier: GPL-3.0-only
//! Read-only x17 DDC-port discovery and SCDC register observation.

use sex_gpu_nv::{chip::Chip, hdmi_diagnostic::HdmiInventory, rm::Session,
    scdc::{self, RmI2cAddress, RmI2cReadTelemetry}, vbios::Vbios, Error};
use sex_pdx::serial_record as log;
use super::{vtd_guard::{self, GuardClock}, Bar0};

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
    let baseline = vtd_guard::establish_baseline(session, bar0, LABEL)?;
    log!("{} vtd_baseline did={} drained={} page_zero={} overflows={:?}", LABEL,
        baseline.domain, baseline.drained, baseline.page_zero_reads, baseline.unit_overflows);
    if baseline.drained != 0 || baseline.page_zero_reads != 0 || baseline.unit_overflows != Some(0) {
        return Err(Error::Gsp("SCDC readback requires zero VT-d faults"));
    }
    let mut clock = GuardClock(baseline, LABEL);
    let topology = Vbios::parse(rom)?.digital_topology()?;
    let mut paths = topology.paths.iter().copied().filter(|path| path.is_hdmi_tmds());
    let path = paths.next().ok_or(Error::Gsp("no physical HDMI TMDS path"))?;
    if paths.next().is_some() { return Err(Error::Gsp("ambiguous physical HDMI TMDS paths")); }
    if path.hpd_gpio.and_then(|gpio| gpio.sample_ga104(bar0).asserted) != Some(true) {
        return Err(Error::Gsp("powered HDMI sink not asserted"));
    }

    let mut inventory = HdmiInventory::default();
    let monitor = inventory.probe(session, bar0, &mut clock, path, |connection| {
        log!("{} connection={:?}", LABEL, connection);
    })?.ok_or(Error::Gsp("HDMI monitor disconnected during DDC discovery"))?;
    log!("{} target display={:#x} dcb_edid={} edid_fnv64={:016x}",
        LABEL, monitor.display_id, path.edid_port, monitor.edid_fingerprint);

    let mut matched = None;
    for port in scdc::RM_I2C_FIRST_PORT..=scdc::RM_I2C_LAST_PORT {
        let seven = read_edid_identity(session, bar0, &mut clock, port, RmI2cAddress::SevenBit)?;
        let wire = read_edid_identity(session, bar0, &mut clock, port, RmI2cAddress::Wire)?;
        if let (Some(seven), Some(wire)) = (seven, wire) {
            log!("{} address_compare port={:#x} same_data={}", LABEL, port, seven == wire);
        }
        for (address, identity) in [(RmI2cAddress::SevenBit, seven), (RmI2cAddress::Wire, wire)] {
            match identity {
                Some(identity) if identity == monitor.edid_prefix => {
                    let candidate = Bus { port, address };
                    log!("{} edid_match port={:#x} address={:?}", LABEL, port, address);
                    if matched.replace(candidate).is_some() {
                        return Err(Error::Gsp("ambiguous R535 I2C ports match HDMI EDID"));
                    }
                }
                Some(identity) => {
                    let summary = scdc::edid_identity_summary(&identity);
                    log!("{} candidate_miss port={:#x} address={:?} returned_count=8+8 fnv64={:016x} first_fnv64={:016x} second_fnv64={:016x} header={} all_zero={} repeated_chunk={}",
                        LABEL, port, address, summary.fnv64, summary.first_fnv64,
                        summary.second_fnv64, summary.header, summary.all_zero,
                        summary.repeated_chunk);
                }
                None => {}
            }
        }
    }
    let bus = matched.ok_or(Error::Gsp("no R535 I2C port matches HDMI EDID"))?;
    let prefix = read_edid_identity(session, bar0, &mut clock, bus.port, bus.address)?
        .ok_or(Error::Gsp("incomplete HDMI EDID identity recheck"))?;
    if prefix != monitor.edid_prefix {
        return Err(Error::Gsp("HDMI EDID changed after R535 I2C discovery"));
    }
    if path.hpd_gpio.and_then(|gpio| gpio.sample_ga104(bar0).asserted) != Some(true) {
        return Err(Error::Gsp("HDMI HPD lost before SCDC readback"));
    }
    let mut value = [0];
    let count = session.i2c_read_register(bar0, &mut clock, bus.port,
        bus.address.encode(scdc::I2C_ADDRESS), scdc::TMDS_CONFIG, &mut value)?;
    if count != value.len() {
        log!("{} scdc_count_mismatch returned_count={} expected={}", LABEL, count, value.len());
        return Err(Error::Gsp("short SCDC TMDS_CONFIG readback"));
    }
    clock.check()?;
    Ok((bus, value[0]))
}

fn read_edid_identity(session: &mut Session<'_, '_>, bar0: &mut Bar0,
    clock: &mut GuardClock, port: u32, address: RmI2cAddress) -> Result<Option<[u8; 16]>, Error>
{
    let mut first = [0; 8];
    let mut second = [0; 8];
    for (register, out) in [(0u8, &mut first), (8u8, &mut second)] {
        let mut telemetry = RmI2cReadTelemetry::default();
        match session.i2c_read_register_observed(bar0, clock, port,
            address.encode(EDID_ADDRESS), register, out, &mut telemetry)
        {
            Ok(8) => {}
            Ok(count) => {
                log!("{} candidate_short port={:#x} address={:?} register={:#04x} returned_count={}",
                    LABEL, port, address, register, count);
                return Ok(None);
            }
            Err(Error::Rm { .. }) => return Ok(None),
            Err(error) => {
                log!("{} codec_error port={:#x} address={:?} register={:#04x} change_mask={:#06x} telemetry={:?}",
                    LABEL, port, address, register, telemetry.structural_change_mask(), telemetry);
                return Err(error);
            }
        }
    }
    scdc::edid_identity(&first, &second).map(Some)
}
