// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The lease kind table BOOT applies: every kind is recognised again from the class
//! word its lease carries, and its register prefix fits the view it may be given.
use sex_pdx::lease_kind::{Kind, CLASS_AHCI, CLASS_HDA, GENERIC};
use sex_pdx::pci_command as c;

const ALL: [(Kind, u32); 7] = [
    (Kind::Hda, 0x04_03_00),
    (Kind::Ahci, 0x01_06_01),
    (Kind::Wifi, 0x02_80_00),
    (Kind::SerialIo, 0x0c_80_00),
    (Kind::Thunderbolt, 0x0c_03_40),
    (Kind::NvidiaGpu, 0x03_00_00),
    (Kind::Generic, 0x08_80_00),
];

#[test]
fn a_lease_names_its_own_kind() {
    for (kind, code) in ALL {
        assert_eq!(Kind::of_class(kind.class(code)), Some(kind), "{kind:?}");
    }
    // The programming interface survives where the driver reads it, and only there.
    assert_eq!(Kind::Hda.class(0x04_03_80), CLASS_HDA | 0x80);
    assert_eq!(Kind::Ahci.class(0x01_06_01), CLASS_AHCI);
    assert_eq!(Kind::Generic.class(0x02_00_00), GENERIC | 0x02_00_00);
    // IDE and RAID SATA are not AHCI; an ordinary NIC or NVMe is no class lease.
    for other in [0x01_06_00, 0x01_04_00, 0x02_00_00, 0x01_08_02, 0x0c_03_30] {
        assert_eq!(Kind::of_class(other), None, "{other:#x}");
    }
}

#[test]
fn every_kind_fits_its_view_and_names_its_pool() {
    for (kind, _) in ALL {
        assert!(kind.registers_end() <= kind.view_max(), "{kind:?}");
        assert!(kind.registers_end() >= 0x100, "{kind:?}");
        assert_eq!(kind.bar(), if kind == Kind::Ahci { 5 } else { 0 });
        let (region, bytes) = kind.dma();
        // Only Serial IO has no DMA, and so only it may not set bus mastering.
        assert_eq!(bytes == 0, kind == Kind::SerialIo, "{kind:?}");
        assert_eq!(region == 0, kind == Kind::SerialIo, "{kind:?}");
        assert_eq!(kind.command_bits(), if kind == Kind::SerialIo { c::MEMORY } else { c::NIC_BITS });
    }
    // Pools that share a service with another driver sit in their own slots.
    assert_eq!(Kind::Wifi.dma_slot(), c::SLOT_WIFI_DMA);
    assert_eq!(Kind::Thunderbolt.dma_slot(), c::SLOT_THUNDERBOLT_DMA);
    assert_eq!(Kind::Hda.dma_slot(), sex_pdx::SLOT_DMA_REGION);
    // Parts firmware may leave asleep; AHCI and Thunderbolt are woken by other means.
    let woken: Vec<_> = ALL.iter().filter(|(k, _)| k.wakes()).map(|(k, _)| *k).collect();
    assert_eq!(woken, [Kind::Hda, Kind::Wifi, Kind::SerialIo, Kind::NvidiaGpu]);
}
