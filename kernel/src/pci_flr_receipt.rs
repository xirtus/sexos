// SPDX-License-Identifier: GPL-3.0-only
//! Read-only PCIe FLR evidence for BOOT's device snapshot.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unavailable {
    Identity(u32),
    MissingPcie,
    InvalidCapabilityList,
    ConfigRead,
    InvalidBar,
    UnstableBars,
}

impl Unavailable {
    pub(super) fn reason(self) -> &'static str {
        match self {
            Self::Identity(u32::MAX) => "identity_unreadable",
            Self::Identity(_) => "identity_changed",
            Self::MissingPcie => "no_pcie_capability",
            Self::InvalidCapabilityList => "invalid_capability_list",
            Self::ConfigRead => "config_unreadable",
            Self::InvalidBar => "invalid_gpu_bar",
            Self::UnstableBars => "gpu_bars_changed",
        }
    }
}

/// GA104 PF BAR addresses sampled after containment. This is read-only
/// evidence; stable BARs do not imply a reset or release any DMA backing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ga104Bars {
    pub(super) bar0: u64,
    pub(super) bar1: u64,
    pub(super) bar3: u64,
}

fn ga104_bars_once(read: &impl Fn(u8) -> u32) -> Result<Ga104Bars, Unavailable> {
    let bar0 = read(0x10);
    let bar1 = read(0x14);
    let bar1_hi = read(0x18);
    let bar3 = read(0x1c);
    let bar3_hi = read(0x20);
    if [bar0, bar1, bar1_hi, bar3, bar3_hi].contains(&u32::MAX) {
        return Err(Unavailable::ConfigRead);
    }
    // GA104 uses a 32-bit register BAR and two 64-bit memory BARs.
    if bar0 & 0x7 != 0 || bar1 & 0x7 != 4 || bar3 & 0x7 != 4 {
        return Err(Unavailable::InvalidBar);
    }
    let bars = Ga104Bars {
        bar0: u64::from(bar0 & !0xf),
        bar1: (u64::from(bar1_hi) << 32) | u64::from(bar1 & !0xf),
        bar3: (u64::from(bar3_hi) << 32) | u64::from(bar3 & !0xf),
    };
    if bars.bar0 == 0 || bars.bar1 == 0 || bars.bar3 == 0 {
        return Err(Unavailable::InvalidBar);
    }
    Ok(bars)
}

pub(super) fn read_ga104_bars(
    expected_id: u32,
    read: impl Fn(u8) -> u32,
) -> Result<Ga104Bars, Unavailable> {
    let id = read(0);
    if id != expected_id { return Err(Unavailable::Identity(id)); }
    let first = ga104_bars_once(&read)?;
    let second = ga104_bars_once(&read)?;
    let id = read(0);
    if id != expected_id { return Err(Unavailable::Identity(id)); }
    if first != second { return Err(Unavailable::UnstableBars); }
    Ok(first)
}

/// The type-0/1 standard capability list. Follow its links, never fixed offsets.
pub(super) fn pcie_capability(read: impl Fn(u8) -> u32) -> Result<u8, Unavailable> {
    let status = read(0x04);
    if status == u32::MAX { return Err(Unavailable::ConfigRead); }
    if status & (1 << 20) == 0 { return Err(Unavailable::MissingPcie); }
    let ptr = read(0x34);
    if ptr == u32::MAX { return Err(Unavailable::ConfigRead); }
    let mut at = ptr as u8 & !3;
    let mut seen = 0u64;
    while at != 0 {
        if at < 0x40 || seen & (1u64 << (at / 4)) != 0 {
            return Err(Unavailable::InvalidCapabilityList);
        }
        seen |= 1u64 << (at / 4);
        let header = read(at);
        if header == u32::MAX { return Err(Unavailable::ConfigRead); }
        if header as u8 == 0x10 {
            return at.checked_add(8).map(|_| at).ok_or(Unavailable::InvalidCapabilityList);
        }
        at = (header >> 8) as u8 & !3;
    }
    Err(Unavailable::MissingPcie)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct FlrStatus {
    pub(super) capability: u8,
    pub(super) device_capabilities: u32,
    pub(super) device_status: u16,
    pub(super) command: u16,
    device_control: u16,
}

impl FlrStatus {
    // PCI_EXP_DEVCAP_FLR and PCI_EXP_DEVSTA_TRPND.
    pub(super) fn supported(&self) -> bool { self.device_capabilities & (1 << 28) != 0 }
    pub(super) fn transaction_pending(&self) -> bool { self.device_status & (1 << 5) != 0 }

    /// PCI containment after clearing Bus Master. This is only an observation:
    /// it does not retire GPU references or authorize a reset or DMA reuse.
    pub(super) fn contained_after(&self, command_readback: u16) -> bool {
        self.command == command_readback
            && command_readback & (1 << 2) == 0 // PCI_COMMAND_BUS_MASTER
            && !self.transaction_pending()
    }

    /// Device Control occupies the low half of the config dword. The upper
    /// half is Device Status, whose error fields are write-one-to-clear.
    pub(super) fn reset_write(&self) -> Option<u32> {
        (self.supported() && self.command & (1 << 2) == 0)
            .then_some(u32::from(self.device_control | 1 << 15))
    }
}

pub(super) fn read_flr(
    expected_id: u32,
    pcie: Result<u8, Unavailable>,
    read: impl Fn(u8) -> u32,
) -> Result<FlrStatus, Unavailable> {
    let id = read(0);
    if id != expected_id { return Err(Unavailable::Identity(id)); }
    let capability = pcie?;
    let command_status = read(0x04);
    let device_capabilities = read(capability + 4);
    let control_status = read(capability + 8);
    let id = read(0);
    if id != expected_id { return Err(Unavailable::Identity(id)); }
    let device_status = (control_status >> 16) as u16;
    if command_status as u16 == u16::MAX || device_capabilities == u32::MAX || device_status == u16::MAX {
        return Err(Unavailable::ConfigRead);
    }
    Ok(FlrStatus { capability, device_capabilities, device_status, command: command_status as u16,
        device_control: control_status as u16 })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GPU: u32 = 0x24dd_10de;
    fn config() -> [u32; 64] {
        let mut config = [0; 64];
        config[0] = GPU;
        config[0x04 / 4] = 1 << 20;
        config[0x34 / 4] = 0x50;
        config[0x50 / 4] = 0x9005;
        config[0x90 / 4] = 0x0002_0010;
        config[0x10 / 4] = 0x6000_0000;
        config[0x14 / 4] = 0x8000_000c;
        config[0x18 / 4] = 0x0000_0001;
        config[0x1c / 4] = 0xa000_0004;
        config[0x20 / 4] = 0x0000_0001;
        config
    }

    fn sample(config: &[u32; 64]) -> Result<FlrStatus, Unavailable> {
        let read = |at| config[usize::from(at) / 4];
        read_flr(GPU, pcie_capability(read), read)
    }

    #[test]
    fn tracks_flr_and_status_bits_independently() {
        let mut space = config();
        for (cap, status, flr, pending) in [(0, 0x8020, false, false),
            (0x1000_0000, 0x8020, true, false), (0, 0x0020_0000, false, true),
            (0x1000_0000, 0x0020_0000, true, true)]
        {
            space[0x94 / 4] = cap;
            space[0x98 / 4] = status;
            space[0x04 / 4] = (1 << 20) | 6;
            let result = sample(&space).unwrap();
            assert_eq!(result.capability, 0x90);
            assert_eq!(result.device_status, (status >> 16) as u16);
            assert_eq!(result.command, 6);
            assert_eq!(result.supported(), flr);
            assert_eq!(result.transaction_pending(), pending);
        }
    }

    #[test]
    fn rejects_function_disappearance_during_sampling() {
        let reads = core::cell::Cell::new(0);
        let read = |at| {
            if at != 0 { return 0; }
            let count = reads.get();
            reads.set(count + 1);
            if count == 0 { GPU } else { u32::MAX }
        };
        assert_eq!(read_flr(GPU, Ok(0x90), read), Err(Unavailable::Identity(u32::MAX)));
    }

    #[test]
    fn reset_write_requires_bus_master_disabled_and_preserves_error_status() {
        let mut space = config();
        space[0x94 / 4] = 1 << 28;
        space[0x98 / 4] = 0x000f_1234;
        assert_eq!(sample(&space).unwrap().reset_write(), Some(0x9234));
        space[0x04 / 4] |= 1 << 2;
        assert_eq!(sample(&space).unwrap().reset_write(), None);
        space[0x04 / 4] &= !(1 << 2);
        space[0x94 / 4] = 0;
        assert_eq!(sample(&space).unwrap().reset_write(), None);
    }

    #[test]
    fn containment_requires_matching_command_and_no_pending_transaction() {
        let mut space = config();
        space[0x04 / 4] = (1 << 20) | 0x0002;
        let clean = sample(&space).unwrap();
        assert!(clean.contained_after(0x0002));
        assert!(!clean.contained_after(0x0006));
        space[0x04 / 4] |= 0x0004;
        assert!(!sample(&space).unwrap().contained_after(0x0006));
        space[0x04 / 4] &= !0x0004;
        space[0x98 / 4] = 1 << 21;
        assert!(!sample(&space).unwrap().contained_after(0x0002));
    }

    #[test]
    fn rejects_missing_broken_or_unreadable_configuration() {
        for (offset, value, result) in [
            (0, 0x228b_10de, Unavailable::Identity(0x228b_10de)),
            (0, u32::MAX, Unavailable::Identity(u32::MAX)),
            (0x04, 0, Unavailable::MissingPcie),
            (0x04, 0x0010_ffff, Unavailable::ConfigRead),
            (0x34, u32::MAX, Unavailable::ConfigRead),
            (0x50, 0x5005, Unavailable::InvalidCapabilityList),
            (0x90, u32::MAX, Unavailable::ConfigRead),
            (0x94, u32::MAX, Unavailable::ConfigRead),
            (0x98, u32::MAX, Unavailable::ConfigRead),
            (0x98, 0xffff_0000, Unavailable::ConfigRead),
        ] {
            let mut space = config();
            space[offset / 4] = value;
            assert_eq!(sample(&space), Err(result));
        }
        let mut space = config();
        space[0x50 / 4] = 0xfc05;
        space[0xfc / 4] = 0x10;
        assert_eq!(sample(&space), Err(Unavailable::InvalidCapabilityList));
    }

    #[test]
    fn reads_64_bit_bars_and_rejects_unstable_or_unreadable_postflight() {
        let space = config();
        let read = |at| space[usize::from(at) / 4];
        assert_eq!(read_ga104_bars(GPU, read), Ok(Ga104Bars {
            bar0: 0x6000_0000, bar1: 0x1_8000_0000, bar3: 0x1_a000_0000,
        }));

        let bar1_reads = core::cell::Cell::new(0);
        let changing = |at| {
            if at == 0x14 {
                let n = bar1_reads.get();
                bar1_reads.set(n + 1);
                if n == 1 { return 0x9000_000c; }
            }
            space[usize::from(at) / 4]
        };
        assert_eq!(read_ga104_bars(GPU, changing), Err(Unavailable::UnstableBars));

        for (at, value, expected) in [
            (0x10, u32::MAX, Unavailable::ConfigRead),
            (0x14, 0x8000_0000, Unavailable::InvalidBar),
            (0x20, u32::MAX, Unavailable::ConfigRead),
            (0x1c, 0, Unavailable::InvalidBar),
        ] {
            let broken = |offset| if offset == at { value } else { read(offset) };
            assert_eq!(read_ga104_bars(GPU, broken), Err(expected));
        }
    }
}
