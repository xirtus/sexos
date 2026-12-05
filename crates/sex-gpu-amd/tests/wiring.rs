// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Slice A4: an A14-shaped VBIOS (built here from the atomfirmware.h layouts)
//! inside an ACPI VFCT table, its display paths and GPIO wiring, and HPD
//! polling against simulated registers.
use std::collections::HashMap;
use sex_gpu_amd::hpd::{self, Watch};
use sex_gpu_amd::regs::SEG2;
use sex_gpu_amd::vbios::{self, Connector, Path, Rom, VbiosError};
use sex_gpu_amd::Mmio;

fn put16(b: &mut Vec<u8>, at: usize, v: u16) { b[at..at + 2].copy_from_slice(&v.to_le_bytes()); }
fn put32(b: &mut Vec<u8>, at: usize, v: u32) { b[at..at + 4].copy_from_slice(&v.to_le_bytes()); }

/// Connector object id: type 3, enum, id. Encoder: type 2.
fn conn(id: u8, e: u8) -> u16 { 3 << 12 | (e as u16) << 8 | id as u16 }
fn enc(id: u8, e: u8) -> u16 { 2 << 12 | (e as u16) << 8 | id as u16 }

struct P { object: u16, encoder: u16, tag: u16, hpd_pin: u8, i2c: u8, caps: u16, usb_c: bool }

/// A 64 KiB AtomBIOS image: ROM header, master data table, GPIO pin LUT,
/// display object info (v1.`crev`) with records.
fn rom(paths: &[P], crev: u8) -> Vec<u8> {
    let mut b = vec![0u8; 0x10000];
    b[0] = 0x55; b[1] = 0xAA; b[2] = 0x80;
    let header = 0x100; let master = 0x200; let gpio = 0x400; let objects = 0x800;
    put16(&mut b, 0x48, header as u16);
    b[header + 4..header + 8].copy_from_slice(b"ATOM");
    put16(&mut b, header + 32, master as u16);
    put16(&mut b, master, 4 + 35 * 2);
    put16(&mut b, master + 4 + 12 * 2, gpio as u16);
    put16(&mut b, master + 4 + 22 * 2, objects as u16);
    put16(&mut b, master + 4 + 4 * 2, 0x300); put16(&mut b, 0x300, 8);
    // GPIO pins: HPD1..4 (ids 0x10..), DDC1..4 (ids 0x90.. with the I2C HW cap bit).
    let pins: Vec<(u32, u8, u8)> = (0..4u32).map(|i| (SEG2 + vbios::DC_GPIO_HPD_A, [0u8, 8, 16, 24][i as usize], 0x10 + i as u8))
        .chain((0..4u32).map(|i| (SEG2 + vbios::DC_GPIO_DDC1_A + 4 * i, 0, 0x90 + i as u8))).collect();
    put16(&mut b, gpio, (4 + pins.len() * 8) as u16);
    for (i, (reg, shift, id)) in pins.iter().enumerate() {
        let o = gpio + 4 + i * 8;
        put32(&mut b, o, *reg); b[o + 4] = *shift; b[o + 6] = *id;
    }
    let records_at = objects + 8 + paths.len() * 16;
    put16(&mut b, objects, (records_at + paths.len() * 32 - objects) as u16);
    b[objects + 2] = 1; b[objects + 3] = crev;
    b[objects + 6] = paths.len() as u8;
    for (i, p) in paths.iter().enumerate() {
        let o = objects + 8 + i * 16;
        let r = records_at + i * 32;
        put16(&mut b, o, p.object);
        put16(&mut b, o + 2, (r - objects) as u16);
        put16(&mut b, o + 4, p.encoder);
        put16(&mut b, o + 12, p.tag);
        // I2C, HPD, connector caps, encoder caps, end.
        b[r] = 1; b[r + 1] = 4; b[r + 2] = p.i2c;
        b[r + 4] = 2; b[r + 5] = 4; b[r + 6] = p.hpd_pin;
        b[r + 8] = 3; b[r + 9] = 4; put16(&mut b, r + 10, p.caps);
        b[r + 12] = 20; b[r + 13] = 6; put32(&mut b, r + 14, if p.usb_c { 0x100 } else { 0 });
        b[r + 18] = 0xFF;
    }
    b
}

/// The TUF A14's likely wiring: eDP on PHY A, HDMI on B, two USB-C DP on C and D.
fn a14_paths() -> Vec<P> {
    vec![
        P { object: conn(6, 1), encoder: enc(1, 1), tag: 0x0002, hpd_pin: 0x10, i2c: 0x90, caps: 3, usb_c: false },
        P { object: conn(3, 1), encoder: enc(1, 2), tag: 0x0008, hpd_pin: 0x11, i2c: 0x91, caps: 0, usb_c: false },
        P { object: conn(5, 1), encoder: enc(2, 1), tag: 0x0080, hpd_pin: 0x12, i2c: 0x92, caps: 0, usb_c: true },
        P { object: conn(5, 2), encoder: enc(2, 2), tag: 0x0200, hpd_pin: 0x13, i2c: 0x93, caps: 0, usb_c: true },
    ]
}

/// VFCT with a dGPU image first, then the APU's.
fn vfct(images: &[(u32, u16, Vec<u8>)]) -> Vec<u8> {
    let mut t = vec![0u8; 76];
    t[0..4].copy_from_slice(b"VFCT");
    put32(&mut t, 52, 76);
    for (bus, device, img) in images {
        let mut h = vec![0u8; 28];
        put32(&mut h, 0, *bus);
        put16(&mut h, 12, 0x1002); put16(&mut h, 14, *device);
        put32(&mut h, 24, img.len() as u32);
        t.extend_from_slice(&h);
        t.extend_from_slice(img);
    }
    let n = t.len() as u32;
    put32(&mut t, 4, n);
    t
}

#[test]
fn vfct_finds_the_leased_gpus_image() {
    let apu = rom(&a14_paths(), 5);
    let t = vfct(&[(0x03, 0x7480, vec![0x55, 0xAA, 1, 2]), (0xC4, 0x1586, apu.clone())]);
    let r = vbios::vfct_image(&t, 0xC4, u32::MAX, u32::MAX, 0x1002, 0x1586).unwrap();
    assert_eq!(&t[r], &apu[..]);
    assert_eq!(vbios::vfct_image(&t, u32::MAX, u32::MAX, u32::MAX, 0x1002, 0x1586).map(|r| r.len()), Ok(apu.len()));
    assert_eq!(vbios::vfct_image(&t, 0x05, u32::MAX, u32::MAX, 0x1002, 0x1586), Err(VbiosError::NoImage));
    assert_eq!(vbios::vfct_image(b"APIC", 0, 0, 0, 0x1002, 0x1586), Err(VbiosError::NoImage));
    // An empty entry is stepped over, as amdgpu does.
    let e = vfct(&[(0x03, 0x7480, vec![]), (0xC4, 0x1586, apu.clone())]);
    assert_eq!(vbios::vfct_image(&e, 0xC4, u32::MAX, u32::MAX, 0x1002, 0x1586).map(|r| r.len()), Ok(apu.len()));
    // An image claiming more bytes than the table holds.
    let mut bad = t.clone();
    put32(&mut bad, 76 + 24, 0x10_0000);
    assert_eq!(vbios::vfct_image(&bad, u32::MAX, u32::MAX, u32::MAX, 0x1002, 0x1586), Err(VbiosError::Malformed));
}

#[test]
fn a14_display_paths_and_wiring() {
    for crev in [4, 5] {
        let img = rom(&a14_paths(), crev);
        let rom = Rom::parse(&img).unwrap();
        assert!(rom.has_firmware_info());
        let mut out = [Path::EMPTY; 8];
        let n = rom.wiring(SEG2, &mut out).unwrap();
        assert_eq!(n, 4);
        let kinds: Vec<_> = out[..n].iter().map(|p| (p.connector, p.transmitter, p.hpd, p.ddc)).collect();
        assert_eq!(kinds, vec![
            (Connector::Edp, Some(0), Some(0), Some(0)),
            (Connector::Hdmi, Some(1), Some(1), Some(1)),
            (Connector::DisplayPort, Some(2), Some(2), Some(2)),
            (Connector::DisplayPort, Some(3), Some(3), Some(3)),
        ]);
        assert!(out[0].is_panel() && out[0].internal && out[0].backlight);
        assert!(!out[1].is_panel() && out[2].usb_c && !out[1].usb_c);
        // A different segment base resolves nothing: the receipt shows the mismatch.
        let n = rom.wiring(SEG2 + 0x10, &mut out).unwrap();
        assert!(out[..n].iter().all(|p| p.hpd.is_none() && p.ddc.is_none()));
    }
}

#[test]
fn damaged_images_are_errors_not_panics() {
    let img = rom(&a14_paths(), 5);
    assert_eq!(Rom::parse(&img[..0x40]).err(), Some(VbiosError::Short));
    let mut x = img.clone(); x[0] = 0;
    assert_eq!(Rom::parse(&x).err(), Some(VbiosError::NotRom));
    let mut x = img.clone(); x[0x104] = b'X';
    assert_eq!(Rom::parse(&x).err(), Some(VbiosError::NotAtom));
    let mut x = img.clone(); x[0x803] = 3;
    assert_eq!(Rom::parse(&x).unwrap().paths(&mut [Path::EMPTY; 4]), Err(VbiosError::Revision(1, 3)));
    // Truncations and single-byte damage anywhere in the tables never panic.
    for cut in (0..0xA00).step_by(7) { let _ = Rom::parse(&img[..cut]).map(|r| r.wiring(SEG2, &mut [Path::EMPTY; 8])); }
    for at in 0x100..0xA00 {
        let mut x = img.clone(); x[at] ^= 0xFF;
        let _ = Rom::parse(&x).map(|r| r.wiring(SEG2, &mut [Path::EMPTY; 8]));
    }
}

#[test]
fn object_ids() {
    assert_eq!(vbios::transmitter(enc(1, 1)), Some(0));
    assert_eq!(vbios::transmitter(enc(3, 2)), Some(5));
    assert_eq!(vbios::transmitter(enc(4, 1)), None);
    assert_eq!(vbios::transmitter(conn(1, 1)), None);
    assert_eq!(Connector::from_object(conn(6, 1)).name(), "eDP");
    assert_eq!(Connector::from_object(enc(6, 1)), Connector::Other(0));
    assert_eq!(vbios::hpd_of(SEG2, SEG2 + vbios::DC_GPIO_HPD_A, 26), Some(4));
    assert_eq!(vbios::ddc_of(SEG2, SEG2 + vbios::DC_GPIO_DDC1_A + 16), Some(4));
    assert_eq!(vbios::ddc_of(SEG2, SEG2 + vbios::DC_GPIO_DDC1_A + 2), None);
}

#[derive(Default)]
struct Regs(HashMap<u32, u32>);
impl Mmio for Regs {
    fn read(&mut self, o: u32) -> u32 { *self.0.get(&o).unwrap_or(&0) }
    fn write(&mut self, o: u32, v: u32) { self.0.insert(o, v); }
}

#[test]
fn hotplug_is_polled_per_connector() {
    // dcn_3_5_1_offset.h: regHPD1_DC_HPD_INT_STATUS 0x1f1c, regHPD0_DC_HPD_CONTROL 0x1f16.
    assert_eq!(hpd::hpd(1, hpd::HPD_INT_STATUS), (SEG2 + 0x1F1C) * 4);
    let mut r = Regs::default();
    r.write(hpd::hpd(0, hpd::HPD_INT_STATUS), hpd::HPD_SENSE); // panel present
    let mut w = Watch::new(&mut r, &[0, 1, 2, 3]);
    assert_eq!(w.level, 1);
    assert!((0..4).all(|b| r.read(hpd::hpd(b, hpd::HPD_CONTROL)) & hpd::HPD_EN != 0), "filters enabled");
    assert_eq!(w.poll(&mut r), (0, 0));
    r.write(hpd::hpd(1, hpd::HPD_INT_STATUS), hpd::HPD_SENSE); // HDMI monitor plugged
    assert_eq!(w.poll(&mut r), (0b10, 0));
    r.write(hpd::hpd(1, hpd::HPD_INT_STATUS), 0);
    r.write(hpd::hpd(2, hpd::HPD_INT_STATUS), hpd::HPD_SENSE);
    assert_eq!(w.poll(&mut r), (0b100, 0b10));
    // Blocks not watched never report.
    r.write(hpd::hpd(4, hpd::HPD_INT_STATUS), hpd::HPD_SENSE);
    assert_eq!(w.poll(&mut r), (0, 0));
}
