// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
mod common;
use common::{vbios, w16, w32};
use sex_gpu_nv::{dcb::DigitalPath, vbios::Vbios, Mmio};

const DCB: usize = 0x300;
const CON: usize = 0x500;
const OUT: usize = DCB + 0x20;

fn board() -> Vec<u8> {
    let mut rom = vbios();
    w16(&mut rom, 0x36, DCB as u16);
    rom[DCB..DCB+4].copy_from_slice(&[0x41, 0x20, 6, 8]);
    w32(&mut rom, DCB+6, 0x4edc_bdcb);
    w16(&mut rom, DCB+0x14, CON as u16);
    rom[CON..CON+5].copy_from_slice(&[0x40, 5, 2, 4, 0]);
    rom[CON+5] = 0x47;
    rom[CON+9] = 0x61;
    w32(&mut rom, OUT, 0x0400_1f72);
    w32(&mut rom, OUT+4, (1 << 17) | (2 << 4));
    w32(&mut rom, OUT+8, 0xf);
    w32(&mut rom, OUT+16, 0x0400_1f76);
    w32(&mut rom, OUT+24, (1 << 28) | 0xf002); // virtual
    w32(&mut rom, OUT+32, 0xe);
    w32(&mut rom, OUT+40, 0xf002); // unreachable after EOL
    rom
}

#[test]
fn preserves_shared_connector_paths_and_versioned_assignment() {
    let mut rom = board();
    for version in [0x40, 0x41] {
        rom[DCB] = version;
        let topo = Vbios::parse(&rom).unwrap().digital_topology().unwrap();
        assert_eq!(topo.dcb_version, version);
        assert_eq!(topo.paths.len(), 2);
        assert_eq!(topo.paths[0], DigitalPath { dcb_index: 0, output_type: 2, connector_index: 1,
            connector_type: 0x61, hpd_gpio: None, edid_port: 7, possible_heads: 15, assignment_mask: 4,
            link_mask: 2, hdmi_enabled: true });
        assert_eq!((topo.paths[1].dcb_index, topo.paths[1].output_type, topo.paths[1].connector_index), (2, 6, 1));
    }
}

#[test]
fn rejects_malformed_tables_without_reading_the_following_pci_image() {
    for (offset, byte) in [(DCB, 0x42), (DCB+1, 8), (DCB+3, 7), (DCB+6, 0),
                           (CON, 0), (CON+1, 0), (CON+3, 1), (OUT+17, 0xff)] {
        let mut rom = board();
        rom[offset] = byte;
        assert!(Vbios::parse(&rom).unwrap().digital_topology().is_err());
    }
    let mut rom = board();
    w16(&mut rom, DCB+0x14, 0xffb);
    rom[0xffb..0x1000].copy_from_slice(&[0x40, 5, 1, 4, 0]);
    assert!(Vbios::parse(&rom).unwrap().digital_topology().is_err());
}

#[test]
fn resolves_unique_internal_hpd_gpio_without_claiming_plug_state() {
    let mut rom = board();
    let gpio = 0x600;
    w16(&mut rom, DCB + 0x0a, gpio as u16);
    rom[CON+12] = 4; // connector HPD G (function 0x60)
    rom[gpio..gpio+9].copy_from_slice(&[0x41,4,1,5, 0x37,0x60,0,0,0]);
    let pin = |r:&[u8]| Vbios::parse(r).unwrap().digital_topology().unwrap().paths[0].hpd_gpio.map(|gpio| gpio.pin());
    assert_eq!(pin(&rom),Some(0x37));
    rom[gpio]=0x40;
    assert_eq!(pin(&rom),Some(0x17));
    rom[CON+10]=0x10; // multiple HPD functions
    assert_eq!(pin(&rom),None);
    rom[CON+10]=0;
    rom[gpio+2]=2;
    rom[gpio+10]=0x60;
    assert_eq!(pin(&rom),None);
    rom[gpio+2]=1;
    rom[gpio+3]=3; // incomplete GPIO entry
    assert_eq!(pin(&rom),None);
}

struct HpdMmio(u32);

impl Mmio for HpdMmio {
    fn read(&mut self, register: u32) -> u32 {
        assert_eq!(register, 0x021200 + 0x17 * 4);
        self.0
    }

    fn write(&mut self, _: u32, _: u32) {
        panic!("HPD sensing must not write registers");
    }
}

#[test]
fn senses_hpd_using_board_polarity_and_rejects_unreadable_mmio() {
    let gpio = 0x600;
    let mut rom = board();
    w16(&mut rom, DCB + 0x0a, gpio as u16);
    rom[CON + 12] = 4;
    for (version, stride, polarity_byte, polarity_mask) in [(0x40, 4, 3, 1 << 5), (0x41, 5, 4, 1 << 6)] {
        rom[gpio..gpio + 9].copy_from_slice(&[version, 4, 1, stride, 0x17, 0x60, 0, 0, 0]);
        for active_high in [false, true] {
            rom[gpio + 4 + polarity_byte] = if active_high { polarity_mask } else { 0 };
            let route = Vbios::parse(&rom).unwrap().digital_topology().unwrap().paths[0].hpd_gpio.unwrap();
            assert_eq!(route.sample_ga104(&mut HpdMmio(0)).asserted, Some(!active_high));
            assert_eq!(route.sample_ga104(&mut HpdMmio(1 << 14)).asserted, Some(active_high));
            assert_eq!(route.sample_ga104(&mut HpdMmio(u32::MAX)).asserted, None);
        }
    }
}
