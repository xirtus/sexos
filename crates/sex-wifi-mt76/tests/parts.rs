// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Chip table, address windows, firmware files, MCU messages and rings, one by one.
mod sim;
use sex_wifi_mt76::devices::{self, Family};
use sex_wifi_mt76::dma::{self, Rings};
use sex_wifi_mt76::fw::{self, Patch, Ram};
use sex_wifi_mt76::mcu::{self, Command, Event, Seq};
use sex_wifi_mt76::regs as r;
use sex_wifi_mt76::remap::{Remap, Unmapped};
use sex_wifi_mt76::dma::Dma;
use sim::{bytes, make_patch, make_ram, Memory, SimChip, BUS_BASE};

#[test]
fn identifies_the_mediatek_cards_linux_drives() {
    for (v, d, fam) in [(0x14c3, 0x7961, Family::Mt7921), (0x14c3, 0x0608, Family::Mt7921), (0x14c3, 0x7922, Family::Mt7921),
                        (0x0b48, 0x7922, Family::Mt7921), (0x14c3, 0x0616, Family::Mt7921), (0x14c3, 0x7920, Family::Mt7921),
                        (0x14c3, 0x7925, Family::Mt7925), (0x14c3, 0x0717, Family::Mt7925)] {
        assert_eq!(devices::identify(v, d).expect("known").family, fam, "{v:04x}:{d:04x}");
    }
    let c = devices::identify(0x14c3, 0x7925).unwrap();
    assert_eq!(c.patch, "mediatek/mt7925/WIFI_MT7925_PATCH_MCU_1_1_hdr.bin");
    assert_eq!(c.ram, "mediatek/mt7925/WIFI_RAM_CODE_MT7925_1_1.bin");
    assert_eq!(devices::identify(0x14c3, 0x0616).unwrap().ram, "mediatek/WIFI_RAM_CODE_MT7922_1.bin");
    // Not (yet) this driver: MT7902, MT7927/MT7928, the Realtek in the TUF A14.
    for d in [0x7902, 0x7927, 0x6639, 0x0738, 0x7928, 0x7935] {
        assert!(devices::identify(0x14c3, d).is_none());
        assert!(devices::LATER.iter().any(|l| l.1 == d));
    }
    assert!(devices::identify(0x10ec, 0xc852).is_none());
    // An MT7961 strapped as MT7920 takes the MT7920 files.
    let mt7921 = devices::identify(0x14c3, 0x7961).unwrap();
    assert_eq!(devices::refine(mt7921, 0x7920).ram, "mediatek/WIFI_RAM_CODE_MT7961_1a.bin");
    assert_eq!(devices::refine(mt7921, 0x7961), mt7921);
    assert_eq!(devices::revision(0x7961, 0x8a00), 0x7961_0000);
}

#[test]
fn mt7921_windows_low_fixed_and_l1() {
    let mut chip = SimChip::new(Family::Mt7921);
    let mut rm = Remap::new(Family::Mt7921);
    assert_eq!(rm.bar_bytes(), 0x10_0000);
    assert_eq!(rm.translate(&mut chip, 0xd4208), Ok(0xd4208), "below 1 MiB is the BAR itself");
    assert_eq!(rm.translate(&mut chip, r::CONN_ON_LPCTL), Ok(0xe0010), "CONN_INFRA host csr window");
    assert_eq!(rm.translate(&mut chip, r::SWDEF_MODE), Ok(0x9f23c), "MCU SYSRAM config window");
    assert_eq!(rm.translate(&mut chip, r::DMASHDL_SW_CONTROL), Ok(0xd6004));
    assert_eq!(rm.translate(&mut chip, r::WFDMA_DUMMY_CR), Ok(0x2120));
    assert!(chip.writes.is_empty(), "fixed windows move nothing");
    // Linux takes the address one past a window's end too (ofs > size test).
    assert_eq!(rm.translate(&mut chip, 0x820d0000 + 0x10000), Ok(0x40000));
    // L1: the base goes into bits 15:0 of the remap register, the offset into the window.
    chip.regs.insert(r::HIF_REMAP_L1_7921, 0xabcd_0000);
    assert_eq!(rm.translate(&mut chip, r::HW_CHIPID), Ok(0x40000 + 0x200));
    assert_eq!(chip.raw(r::HIF_REMAP_L1_7921), 0xabcd_7001, "upper bits kept");
    assert_eq!(rm.translate(&mut chip, r::WFSYS_SW_RST_B_7921), Ok(0x40140));
    assert_eq!(chip.raw(r::HIF_REMAP_L1_7921) & 0xffff, 0x1800);
    assert_eq!(rm.l1_moves, 2);
    assert_eq!(rm.translate(&mut chip, 0x9000_0000), Err(Unmapped(0x9000_0000)));
    // Through the sim's window decode, the access lands on the chip register.
    assert_eq!(rm.rr(&mut chip, r::HW_CHIPID), Ok(0x7961));
}

#[test]
fn mt7925_windows_restore_l1_and_use_l2() {
    let mut chip = SimChip::new(Family::Mt7925);
    let mut rm = Remap::new(Family::Mt7925);
    assert_eq!(rm.bar_bytes(), 0x20_0000);
    assert_eq!(rm.translate(&mut chip, 0x155024), Ok(0x155024), "below 2 MiB is the BAR itself");
    assert_eq!(rm.translate(&mut chip, r::CONN_ON_LPCTL), Ok(0xe0010));
    assert_eq!(rm.translate(&mut chip, r::WFSYS_SW_RST_B_7925), Ok(0xf0140));
    chip.regs.insert(r::HIF_REMAP_L1_7925, 0x1111_2222);
    assert_eq!(rm.translate(&mut chip, r::HW_CHIPID), Ok(0x130000 + 0x200));
    assert_eq!(chip.raw(r::HIF_REMAP_L1_7925), 0x7001_2222, "base into bits 31:16");
    // The next translated access first puts the old L1 value back.
    assert_eq!(rm.translate(&mut chip, r::CONN_ON_LPCTL), Ok(0xe0010));
    assert_eq!(chip.raw(r::HIF_REMAP_L1_7925), 0x1111_2222);
    // An address outside the fixed table and L1 ranges goes through L2.
    assert_eq!(rm.translate(&mut chip, 0x9000_1234), Ok(0x130000));
    assert_eq!(chip.raw(r::HIF_REMAP_L2_7925), 0x9000_1234);
    assert_eq!(chip.raw(r::HIF_REMAP_L1_7925) >> 16, 0x1850);
    assert_eq!(rm.l2_moves, 1);
    chip.set_chip(0x9000_1234, 0x5a5a);
    assert_eq!(rm.rr(&mut chip, 0x9000_1234), Ok(0x5a5a));
}

#[test]
fn parses_patch_sections_and_download_modes() {
    let f = make_patch(&[(0x90_0000, bytes(5000, 1), 0x0100_0000), (0xe000_2800, bytes(300, 2), fw::PATCH_SEC_NOT_SUPPORT)]);
    let p = Patch::parse(&f).expect("patch");
    assert_eq!(p.sections, 2);
    assert_eq!(&p.platform, b"ALPS");
    let s0 = p.section(0).unwrap();
    assert_eq!((s0.addr, s0.data, s0.mode), (0x90_0000, &bytes(5000, 1)[..], fw::DL_MODE_NEED_RSP | fw::DL_MODE_ENCRYPT | fw::DL_MODE_RESET_SEC_IV));
    assert_eq!(p.section(1).unwrap().mode, fw::DL_MODE_NEED_RSP);
    // AES with key index 2, scramble, plain, unknown.
    assert_eq!(fw::patch_mode(0x0100_0002), Ok(fw::DL_MODE_NEED_RSP | fw::DL_MODE_ENCRYPT | fw::DL_MODE_RESET_SEC_IV | 0x4));
    assert_eq!(fw::patch_mode(0x0200_0000), Ok(fw::DL_MODE_NEED_RSP | fw::DL_MODE_ENCRYPT | fw::DL_CONFIG_ENCRY_MODE_SEL | fw::DL_MODE_RESET_SEC_IV));
    assert_eq!(fw::patch_mode(0), Ok(fw::DL_MODE_NEED_RSP));
    assert_eq!(fw::patch_mode(0x0700_0000), Err(fw::Error::Encryption(7)));
    // Broken files.
    assert_eq!(Patch::parse(&f[..90]).err(), Some(fw::Error::Truncated));
    let mut bad = f.clone();
    bad[96 + 3] = 3;
    assert_eq!(Patch::parse(&bad).err(), Some(fw::Error::SectionType(0x0003_0003)));
    assert_eq!(Patch::parse(&f[..f.len() - 1]).err(), Some(fw::Error::OutOfFile));
}

#[test]
fn parses_ram_regions_skips_non_download_and_finds_the_entry() {
    let f = make_ram(&[(0x90d000, bytes(700, 3), 0x21), (0x221_2800, bytes(9000, 4), 0x01), (0, bytes(64, 5), fw::FW_FEATURE_NON_DL)], 0x18);
    let ram = Ram::parse(&f).expect("ram");
    assert_eq!((ram.chip_id, ram.regions), (0x18, 3));
    assert_eq!(ram.version, b"____000000");
    let r0 = ram.region(0).unwrap().piece.unwrap();
    assert_eq!((r0.addr, r0.data.len()), (0x90d000, 700));
    assert_eq!(r0.mode, fw::DL_MODE_NEED_RSP | fw::DL_MODE_ENCRYPT | fw::DL_MODE_RESET_SEC_IV);
    let r1 = ram.region(1).unwrap().piece.unwrap();
    assert_eq!(r1.data, &bytes(9000, 4)[..], "offsets add up from the start of the file");
    assert!(ram.region(2).unwrap().piece.is_none());
    assert_eq!(ram.start(), (0x90d000, fw::FW_START_OVERRIDE));
    assert_eq!(fw::region_mode(0x16), fw::DL_MODE_NEED_RSP | fw::DL_CONFIG_ENCRY_MODE_SEL | 0x6);
    assert_eq!(Ram::parse(&f[..20]).err(), Some(fw::Error::Truncated));
    let none = make_ram(&[(0x1000, bytes(10, 1), 0)], 1);
    assert_eq!(Ram::parse(&none).unwrap().start(), (0, 0));
}

#[test]
fn command_headers_match_linux_layout() {
    let mut buf = [0u8; 80];
    let n = Command::init_download(Family::Mt7921, 0x90_0000, 0x1000, fw::DL_MODE_NEED_RSP).encode(Family::Mt7921, 5, &mut buf);
    assert_eq!(n, 76);
    let w0 = u32::from_le_bytes(buf[0..4].try_into().unwrap());
    assert_eq!(w0, 76 | 2 << 23 | 0x20 << 25);
    assert_eq!(u32::from_le_bytes(buf[4..8].try_into().unwrap()), 1 << 31 | 1 << 16);
    assert_eq!(u16::from_le_bytes([buf[32], buf[33]]), 76 - 32);
    assert_eq!(u16::from_le_bytes([buf[34], buf[35]]), 0x8000 | 0x20 << 10);
    assert_eq!((buf[36], buf[37], buf[38], buf[39], buf[42]), (mcu::CMD_PATCH_START_REQ, 0xa0, 3, 5, 0));
    assert_eq!(&buf[64..76], &[0, 0, 0x90, 0, 0, 0x10, 0, 0, 0, 0, 0, 0x80]);
    // Connac3 puts the header format at bits 15:14 and has no long-format bit.
    Command::restart().encode(Family::Mt7925, 1, &mut buf);
    assert_eq!(u32::from_le_bytes(buf[4..8].try_into().unwrap()), 1 << 14);
    assert!(!Command::restart().wait);
    // Download request kinds.
    assert_eq!(Command::init_download(Family::Mt7921, 0x20_0000, 1, 0).cid, mcu::CMD_PATCH_START_REQ);
    assert_eq!(Command::init_download(Family::Mt7921, 0xe000_2800, 1, 0).cid, mcu::CMD_TARGET_ADDRESS_LEN_REQ);
    assert_eq!(Command::init_download(Family::Mt7925, 0xe000_2800, 1, 0).cid, mcu::CMD_PATCH_START_REQ);
    assert_eq!(Command::init_download(Family::Mt7925, 0x90d000, 1, 0).cid, mcu::CMD_TARGET_ADDRESS_LEN_REQ);
    assert_eq!(Command::fw_start(0x90d000, 1).payload(), &[1, 0, 0, 0, 0, 0xd0, 0x90, 0]);
    // Sequence numbers run 1..=15 and skip 0.
    let mut s = Seq::default();
    let got: Vec<u8> = (0..17).map(|_| s.next()).collect();
    assert_eq!(&got[..], &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 1, 2]);
}

#[test]
fn events_parse_for_both_families() {
    for fam in [Family::Mt7921, Family::Mt7925] {
        let mut chip = SimChip::new(fam);
        chip.event(4, 9, mcu::PATCH_NOT_DL_SEM_SUCCESS);
        let e = chip_event(&mut chip);
        let ev = Event::parse(fam, &e).expect("event");
        assert_eq!((ev.pkt_type, ev.eid, ev.seq, ev.status_byte(), ev.payload.len()), (mcu::PKT_TYPE_RX_EVENT, 4, 9, 2, 4));
        assert!(Event::parse(fam, &e[..10]).is_none());
    }
}

/// Pulls the queued event out of the sim by delivering it into a tiny ring.
fn chip_event(chip: &mut SimChip) -> Vec<u8> {
    let fam = chip.family;
    let mem = Memory::for_family(fam);
    chip.attach(mem.clone());
    let mut rings = Rings::place(fam, BUS_BASE, dma::region_bytes(fam)).unwrap();
    let mut mem2 = mem.clone();
    rings.get(dma::RX_MCU).reset(chip, &mut mem2);
    rings.get(dma::RX_MCU).fill(chip, &mut mem2);
    let mut out = [0u8; 128];
    let (len, more) = rings.get(dma::RX_MCU).take(&mut mem2, &mut out).expect("event delivered");
    assert!(!more);
    out[..len].to_vec()
}

#[test]
fn rings_are_placed_reset_and_moved_like_mt76() {
    let fam = Family::Mt7921;
    assert_eq!(dma::rings(fam)[dma::TX_WM].regs(), 0xd4410, "ring 17");
    assert_eq!(dma::rings(fam)[dma::TX_FWDL].regs(), 0xd4400, "ring 16");
    assert_eq!(dma::rings(fam)[dma::RX_DATA].hw(), 2);
    assert_eq!(dma::rings(fam)[dma::RX_MCU_WA].hw(), 4);
    assert_eq!(dma::rings(Family::Mt7925)[dma::TX_WM].regs(), 0xd43f0, "ring 15");
    assert_eq!(dma::rings(Family::Mt7925)[dma::RX_DATA].regs(), 0xd4520, "ring 2");
    assert!(dma::region_bytes(fam) < 5 << 20);
    assert_eq!(Rings::place(fam, BUS_BASE, 4096).err(), Some(dma::Error::RegionTooSmall { need: dma::region_bytes(fam), have: 4096 }));
    assert_eq!(Rings::place(fam, 0xffff_0000, dma::region_bytes(fam)).err(), Some(dma::Error::AddressTooHigh(0xffff_0000)));

    let mut chip = SimChip::new(fam);
    let mut mem = Memory::for_family(fam);
    chip.attach(mem.clone());
    chip.dma_stuck = true; // hold the chip so the test sees queued descriptors
    let mut rings = Rings::place(fam, BUS_BASE, dma::region_bytes(fam)).unwrap();
    let wm = rings.get(dma::TX_WM);
    wm.reset(&mut chip, &mut mem);
    assert_eq!(chip.raw(0xd4410), (BUS_BASE + wm.desc) as u32, "descriptor base");
    assert_eq!(chip.raw(0xd4414), 256);
    assert_eq!(chip.raw(0xd4418), 0);
    let mut d = [0u8; 16];
    mem.read(wm.desc + 16 * 255, &mut d);
    assert_eq!(u32::from_le_bytes(d[4..8].try_into().unwrap()), r::DMA_CTL_DMA_DONE, "reset marks every descriptor done");
    wm.push(&mut mem, &[&[1, 2, 3], &[4, 5]]).unwrap();
    wm.kick(&mut chip);
    assert_eq!(chip.raw(0xd4418), 1);
    mem.read(wm.desc, &mut d);
    assert_eq!(u32::from_le_bytes(d[4..8].try_into().unwrap()), 5 << 16 | r::DMA_CTL_LAST_SEC0);
    let buf = u32::from_le_bytes(d[0..4].try_into().unwrap()) as u64 - BUS_BASE;
    let mut b = [0u8; 5];
    mem.read(buf, &mut b);
    assert_eq!(b, [1, 2, 3, 4, 5]);
    // The command ring takes at most its pool of 16 buffers in flight.
    for _ in 0..15 { wm.push(&mut mem, &[&[0]]).unwrap(); }
    assert_eq!(wm.push(&mut mem, &[&[0]]), Err(dma::Error::Full));
    assert_eq!(wm.push(&mut mem, &[&[0u8; 3000]]), Err(dma::Error::TooLong(3000)));
    chip.regs.insert(0xd441c, 10);
    assert_eq!(wm.cleanup(&mut chip), 10);
    assert_eq!(wm.queued, 6);
    chip.regs.insert(0xd441c, 999);
    assert_eq!(wm.cleanup(&mut chip), 0, "a DMA index past the ring is ignored");

    let rx = rings.get(dma::RX_MCU);
    rx.reset(&mut chip, &mut mem);
    assert_eq!(rx.fill(&mut chip, &mut mem), 7, "all but one slot");
    assert_eq!(chip.raw(0xd4508), 7);
    let mut out = [0u8; 8];
    assert!(rx.take(&mut mem, &mut out).is_none(), "nothing until the chip marks done");
}
