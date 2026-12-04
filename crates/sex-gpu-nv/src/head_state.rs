// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Sample GA104 display head operating modes before display-common allocation.
//! This observes head state; it neither enumerates framebuffer allocations nor
//! establishes that firmware has relinquished any memory.
use crate::{chip::Chip, rd32, rm::{DisplayInfo, Session, StaticInfo}, Clock, Error, Mmio};

/// Masks are indexed by hardware head ID. Each present head appears in one mode.
/// Reads are sequential; the snapshot supplies no quiescence or lifetime guarantee.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeadModes {
    pub ip_version: u32,
    pub present: u8,
    pub sleep: u8,
    pub snooze: u8,
    pub awake: u8,
}

impl Session<'_, '_> {
    /// NVIDIA 535.113.01 g_kernel_head_nvoc.c binds this register layout to
    /// GA104 plus DISPv0401. Query the internal RM subdevice to verify the IP.
    pub fn ga104_head_modes(&mut self, m: &mut impl Mmio, c: &mut impl Clock, chip: Chip,
        info: &StaticInfo, display: &DisplayInfo) -> Result<HeadModes, Error>
    {
        if chip.chipset != 0x174 { return Err(Error::Gsp("GA104 head state unsupported on this chip")); }
        let r = self.control(m, c, info.internal_client, info.internal_subdevice, 0x2080_0a4b, &[0; 4])?;
        let ip = rd32(r, 0).unwrap();
        if ip & 0xffff_0000 != 0x0401_0000 { return Err(Error::Gsp("unsupported GA104 display IP")); }
        // Nouveau's GA102 display engine uses gv100_head_cnt for both registers.
        let caps = m.read(0x610060);
        let count = m.read(0x610074);
        let present = caps as u8;
        let slots = count & 0xf;
        if caps == u32::MAX || count == u32::MAX || !(1..=4).contains(&slots) ||
            display.heads != slots || present == 0 || present as u32 >= (1 << slots) {
            return Err(Error::Gsp("inconsistent GA104 head inventory"));
        }

        let mut snapshot = HeadModes { ip_version: ip, present, sleep: 0, snooze: 0, awake: 0 };
        for head in 0..slots {
            let bit = 1u8 << head;
            if present & bit == 0 { continue; }
            // R535 disp/v04_00/dev_disp.h: NV_PDISP_FE_CORE_HEAD_STATE.
            let state = m.read(0x612078 + 0x800 * head);
            match (state >> 8) & 3 {
                0 => snapshot.sleep |= bit,
                1 => snapshot.snooze |= bit,
                2 => snapshot.awake |= bit,
                _ => return Err(Error::Gsp("unknown GA104 head operating mode")),
            }
        }
        Ok(snapshot)
    }
}

/// Armed SOR control readback, indexed by hardware SOR ID. Entries outside
/// `present` have no meaning. This supplies no connector or VRAM ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArmedSors {
    pub present: u8,
    pub control: [u32; 4],
}

const SOR_ASSEMBLY: u32 = 0x680300;
const SOR_ARMED: u32 = 0x688300;
const SOR_STRIDE: u32 = 0x20;

/// Raw pending HUB transaction detail from NVIDIA's BAR0 PRIVRING.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrivRingHubFault {
    pub address: u32,
    pub data: u32,
    pub status: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrivRingObservation {
    pub intr0: u32,
    pub intr1: u32,
    pub hub_count: u32,
    pub hub: [Option<PrivRingHubFault>; 8],
}

impl PrivRingObservation {
    fn read(m: &mut impl Mmio) -> Self {
        // Nouveau gk104_privring_intr reads these without acknowledgement.
        let intr0 = m.read(0x120058);
        let intr1 = m.read(0x12005c);
        let hub_count = m.read(0x120070);
        let mut hub = [None; 8];
        if intr0 != u32::MAX && hub_count != u32::MAX {
            for (id, fault) in hub.iter_mut().enumerate().take(hub_count as usize) {
                if intr0 & (0x100 << id) == 0 { continue; }
                let base = 0x122120 + id as u32 * 0x800;
                *fault = Some(PrivRingHubFault {
                    address: m.read(base), data: m.read(base + 4), status: m.read(base + 8),
                });
            }
        }
        Self { intr0, intr1, hub_count, hub }
    }
}

/// Raw BAR0 comparison for GV100-derived SOR bank addresses. R535 inherits
/// routes through RM queries, so its host BAR0 words need separate validation.
#[derive(Debug)]
pub struct SorBankDiagnostics {
    present_heads: u8,
    pub present_sors: u8,
    pub assembly: [u32; 4],
    pub armed: [u32; 4],
    pub before: PrivRingObservation,
    pub after_assembly: PrivRingObservation,
    pub after_armed: PrivRingObservation,
}

impl SorBankDiagnostics {
    pub fn decode_armed(&self) -> Result<ArmedSors, Error> {
        decode_armed(self.present_heads, self.present_sors, self.armed)
    }
}

fn decode_armed(present_heads: u8, present: u8, control: [u32; 4]) -> Result<ArmedSors, Error> {
    // R535 clc67d.h defines OWNER_MASK[7:0], including HEAD4 through
    // HEAD7. Zero means unowned. Keep the full field when validating the
    // sample so absent-head bits cannot be mistaken for a valid route.
    if control.iter().any(|&word| word == u32::MAX || word as u8 & !present_heads != 0) {
        return Err(Error::Gsp("invalid GA104 armed SOR owner mask"));
    }
    Ok(ArmedSors { present, control })
}

fn read_sor_bank(m: &mut impl Mmio, base: u32, present: u8, mut raw: impl FnMut(usize, u32)) -> [u32; 4] {
    let mut control = [0; 4];
    for (id, value) in control.iter_mut().enumerate() {
        if present & (1 << id) == 0 { continue; }
        *value = m.read(base + id as u32 * SOR_STRIDE);
        raw(id, *value);
    }
    control
}

impl HeadModes {
    /// Call after this boot's verified GA104/DISPv0401 head sample. Nouveau's
    /// native GA102 display path uses gv100_sor_cnt and gv100_sor_state's
    /// armed (+0x8000) bank. Its GSP path obtains inherited routes from RM.
    pub fn armed_sors(&self, m: &mut impl Mmio) -> Result<ArmedSors, Error> {
        self.armed_sors_observed(m, |_, _| {})
    }

    /// Report raw words only for SORs authorized by the verified inventory.
    /// Sampling continues across invalid words; any such word rejects the
    /// entire decoded result. The observer receives no ownership attestation.
    pub fn armed_sors_observed(&self, m: &mut impl Mmio, mut raw: impl FnMut(usize, u32))
        -> Result<ArmedSors, Error> {
        let present = self.sor_inventory(m)?;
        let control = read_sor_bank(m, SOR_ARMED, present, &mut raw);
        decode_armed(self.present, present, control)
    }

    /// Observe each present bank separately with PRIVRING snapshots around
    /// the reads. The register samples are read-only and neither acknowledge
    /// a pending error nor attribute it to a specific read.
    pub fn diagnose_sor_banks(&self, m: &mut impl Mmio) -> Result<SorBankDiagnostics, Error> {
        let present_sors = self.sor_inventory(m)?;
        let before = PrivRingObservation::read(m);
        let assembly = read_sor_bank(m, SOR_ASSEMBLY, present_sors, |_, _| {});
        let after_assembly = PrivRingObservation::read(m);
        let armed = read_sor_bank(m, SOR_ARMED, present_sors, |_, _| {});
        let after_armed = PrivRingObservation::read(m);
        Ok(SorBankDiagnostics {
            present_heads: self.present, present_sors, assembly, armed,
            before, after_assembly, after_armed,
        })
    }

    /// Hardware SOR presence only. On the R535 GSP path, the GV100 armed
    /// bank is not an ownership source; use RM active routes and saved map.
    pub fn sor_inventory(&self, m: &mut impl Mmio) -> Result<u8, Error> {
        if self.ip_version >> 16 != 0x0401 {
            return Err(Error::Gsp("unsupported SOR register layout"));
        }
        let caps = m.read(0x610060);
        let counts = m.read(0x610074);
        let present = (caps >> 8) as u8;
        let slots = (counts >> 8) & 15;
        if caps == u32::MAX || counts == u32::MAX || caps as u8 != self.present
            || !(1..=4).contains(&slots) || present == 0 || u32::from(present) >= 1 << slots {
            return Err(Error::Gsp("inconsistent GA104 SOR inventory"));
        }
        Ok(present)
    }
}
