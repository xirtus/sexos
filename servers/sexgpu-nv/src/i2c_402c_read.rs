// SPDX-License-Identifier: GPL-3.0-only
//! Read-only R535 NV40_I2C HDMI EDID correlation and SCDC observation.

use sex_gpu_nv::{chip::Chip, hdmi_diagnostic::{HdmiInventory, HdmiMonitor}, rm::Session,
    scdc, vbios::Vbios, Error};
use sex_pdx::serial_record as log;
use super::{vtd_guard::{self, GuardClock}, Bar0};

const LABEL: &str = "[nvidia.i2c.402c.read]";
const EDID_SLAVE: u8 = 0x50;
const EDID_HEADER: [u8; 8] = [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0];

pub(super) fn probe(session: &mut Session<'_, '_>, bar0: &mut Bar0, chip: Chip, rom: &[u8]) -> ! {
    match run(session, bar0, chip, rom) {
        Ok((port, value)) => log!("{} complete port={} tmds_config={:#04x} roundtrip_feature={}",
            LABEL, port, value, cfg!(feature = "diagnostic-hdmi-scdc-write-roundtrip") as u8),
        Err(error) => log!("{} stopped reason={:?} roundtrip_feature={}", LABEL, error,
            cfg!(feature = "diagnostic-hdmi-scdc-write-roundtrip") as u8),
    }
    super::park()
}

fn run(session: &mut Session<'_, '_>, bar0: &mut Bar0, chip: Chip, rom: &[u8])
    -> Result<(u8, u8), Error>
{
    if chip.chipset != 0x174 || session.first_fault().is_some() {
        return Err(Error::Gsp("NV402C read requires fault-free GA104 GSP-RM"));
    }
    let baseline = vtd_guard::establish_baseline(session, bar0, LABEL)?;
    log!("{} vtd_baseline did={} drained={} page_zero={} overflows={:?}", LABEL,
        baseline.domain, baseline.drained, baseline.page_zero_reads, baseline.unit_overflows);
    if baseline.drained != 0 || baseline.page_zero_reads != 0 || baseline.unit_overflows != Some(0) {
        return Err(Error::Gsp("NV402C read requires zero VT-d faults"));
    }
    let mut clock = GuardClock(baseline, LABEL);
    let topology = Vbios::parse(rom)?.digital_topology()?;
    let mut paths = topology.paths.iter().copied().filter(|path| path.is_hdmi_tmds());
    let path = paths.next().ok_or(Error::Gsp("no physical HDMI TMDS path"))?;
    if paths.next().is_some() { return Err(Error::Gsp("ambiguous physical HDMI TMDS paths")); }
    if path.hpd_gpio.and_then(|gpio| gpio.sample_ga104(bar0).asserted) != Some(true) {
        return Err(Error::Gsp("powered HDMI sink not asserted"));
    }
    let monitor = HdmiInventory::default().probe(session, bar0, &mut clock, path,
        |connection| log!("{} connection={:?}", LABEL, connection))?
        .ok_or(Error::Gsp("active HDMI monitor disconnected"))?;
    log!("{} target display={:#x} dcb_edid={} edid_fnv64={:016x}", LABEL,
        monitor.display_id, path.edid_port, monitor.edid_fingerprint);

    session.nv402c_open(bar0, &mut clock)?;
    let port = match_active_edid_port(session, bar0, &mut clock, &monitor)?;
    if path.hpd_gpio.and_then(|gpio| gpio.sample_ga104(bar0).asserted) != Some(true) {
        return Err(Error::Gsp("HDMI HPD lost before SCDC read"));
    }
    let value = session.nv402c_smbus_byte_read_open(bar0, &mut clock,
        port, scdc::I2C_ADDRESS, scdc::TMDS_CONFIG)?;
    clock.check()?;
    #[cfg(feature = "diagnostic-hdmi-scdc-write-roundtrip")]
    {
        let plan = scdc::plan_lg_4k60(&monitor.edid, value)?;
        // The no-op case is still a readback proof. Avoid an unnecessary
        // sink write when a prior owner already configured high TMDS.
        if plan.requested != plan.previous {
            // HdmiInventory::probe closes DISPLAY_COMMON before returning.
            // Reopen it for this final RM connection/EDID comparison, then
            // release it before the first sink write. A failed comparison
            // leaves TMDS_CONFIG untouched.
            session.open_display_common(bar0, &mut clock)?;
            let same_sink = session.verify_tmds_snapshot(bar0, &mut clock,
                monitor.display_id, monitor.edid_bytes, monitor.edid_fingerprint);
            let closed = session.close_display_common(bar0, &mut clock);
            same_sink?;
            closed?;
            if path.hpd_gpio.and_then(|gpio| gpio.sample_ga104(bar0).asserted) != Some(true) {
                return Err(Error::Gsp("HDMI HPD lost before SCDC write"));
            }
            log!("{} phase=write planned port={} old={:#04x} requested={:#04x}",
                LABEL, port, plan.previous, plan.requested);
            let write = session.nv402c_tmds_config_write_open(bar0, &mut clock, port, plan.requested);
            if let Err(error) = write {
                // RM may fail after a partial sink mutation. Attempt to put
                // the old byte back before leaving this diagnostic epoch.
                let restored = restore_config(session, bar0, &mut clock, port, plan.previous);
                log!("{} phase=write_error restore={:?}", LABEL, restored);
                restored.map_err(|_| Error::Gsp("SCDC write failed and sink restore unverified"))?;
                return Err(error);
            }
            let observed = session.nv402c_smbus_byte_read_open(bar0, &mut clock,
                port, scdc::I2C_ADDRESS, scdc::TMDS_CONFIG);
            let verified = observed.and_then(|observed| {
                scdc::verify_high_tmds_readback(plan, observed)?;
                Ok(observed)
            });
            log!("{} phase=written readback={:?}", LABEL, verified);
            let restored = restore_config(session, bar0, &mut clock, port, plan.previous);
            log!("{} phase=restored result={:?}", LABEL, restored);
            verified?;
            restored?;
            clock.check()?;
        } else {
            scdc::verify_high_tmds_readback(plan, value)?;
            log!("{} phase=already_configured port={} value={:#04x} writes=0", LABEL, port, value);
        }
    }
    session.nv402c_close(bar0, &mut clock)?;
    clock.check()?;
    Ok((port, value))
}

#[cfg(feature = "diagnostic-hdmi-scdc-write-roundtrip")]
fn restore_config(session: &mut Session<'_, '_>, bar0: &mut Bar0,
    clock: &mut GuardClock, port: u8, previous: u8) -> Result<(), Error>
{
    session.nv402c_tmds_config_write_open(bar0, clock, port, previous)?;
    let observed = session.nv402c_smbus_byte_read_open(bar0, clock,
        port, scdc::I2C_ADDRESS, scdc::TMDS_CONFIG)?;
    if observed != previous { return Err(Error::Gsp("SCDC rollback readback mismatch")); }
    Ok(())
}

/// The same EDID correlation gate is used before any 4K60 SCDC write. The
/// caller owns the open NV40_I2C object and checks HPD around this operation.
pub(super) fn match_active_edid_port(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut GuardClock,
    monitor: &HdmiMonitor,
) -> Result<u8, Error> {
    let info = session.nv402c_port_info_open(bar0, clock)?;
    clock.check()?;
    let mut matched = None;
    let mut candidates = 0u8;
    for (port, flags) in info.iter().copied().enumerate() {
        let needed = scdc::NV402C_PORT_IMPLEMENTED | scdc::NV402C_PORT_DDC_CHANNEL
            | scdc::NV402C_PORT_VALID;
        if flags & needed != needed { continue; }
        candidates += 1;
        let port = port as u8;
        let mut prefix = [0u8; 16];
        let mut complete = true;
        for register in 0..prefix.len() {
            if register == 8 && prefix[..8] != EDID_HEADER {
                complete = false;
                break;
            }
            match session.nv402c_smbus_byte_read_open(bar0, clock,
                port, EDID_SLAVE, register as u8) {
                Ok(value) => prefix[register] = value,
                Err(Error::Rm { .. }) => { complete = false; break; }
                Err(error) => return Err(error),
            }
            clock.check()?;
        }
        if complete && prefix == monitor.edid_prefix {
            log!("{} edid_match port={} flags={:#04x}", LABEL, port, flags);
            if matched.replace(port).is_some() {
                return Err(Error::Gsp("ambiguous NV402C ports match active HDMI EDID"));
            }
        } else {
            log!("{} edid_miss port={} complete={} header={}", LABEL,
                port, complete, prefix[..8] == EDID_HEADER);
        }
    }
    log!("{} candidates={} unique_match={}", LABEL, candidates, matched.is_some());
    let port = matched.ok_or(Error::Gsp("no NV402C port matches active HDMI EDID"))?;
    // Recheck the EDID identity before touching the SCDC address.
    for (register, expected) in monitor.edid_prefix.iter().copied().enumerate() {
        let value = session.nv402c_smbus_byte_read_open(bar0, clock,
            port, EDID_SLAVE, register as u8)?;
        if value != expected { return Err(Error::Gsp("HDMI EDID changed before SCDC read")); }
        clock.check()?;
    }
    Ok(port)
}
