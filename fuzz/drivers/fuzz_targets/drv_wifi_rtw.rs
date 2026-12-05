// SPDX-License-Identifier: GPL-3.0-only
//! Realtek RTL8852CE Wi-Fi (crates/sex-wifi-rtw, the A14's card): what the chip and
//! its files hand the driver. The first byte picks a surface:
//! 0 firmware file (multi-firmware container, image headers, sections, secure boot),
//! 1 efuse maps (physical -> logical unpacking, logical and phycap parsing),
//! 2 firmware C2H events through the ack tracker, 3 the RX ring with a hostile chip
//! writing ring indexes, info words, descriptors and packet bytes into DMA memory,
//! 4 the efuse reader against hostile registers (must finish or fail, never hang).
#![cfg_attr(all(fuzzing, feature = "libfuzzer"), no_main)]
use sex_wifi_rtw::{c2h, efuse, fw, h2c, pcie, rx, seq::Progress, Mmio};
use sexos_driver_fuzz::{tick, Src};

struct Chip<'a> { src: Src<'a> }
impl Mmio for Chip<'_> {
    fn read32(&mut self, _: u32) -> u32 { tick(); self.src.u32() }
    fn write32(&mut self, _: u32, _: u32) {}
    fn write8(&mut self, _: u32, _: u8) {}
    fn write16(&mut self, _: u32, _: u16) {}
}

/// DMA memory the chip fills: reads take the next fuzz bytes (the chip may write
/// anything between two reads), bounded by the region's size.
struct Mem<'a> { src: Src<'a>, bytes: u64 }
impl pcie::Dma for Mem<'_> {
    fn write(&mut self, offset: u64, b: &[u8]) { assert!(offset + b.len() as u64 <= self.bytes, "DMA write past the region"); }
    fn read(&mut self, offset: u64, out: &mut [u8]) {
        tick();
        assert!(offset + out.len() as u64 <= self.bytes, "DMA read past the region: {offset:#x}+{}", out.len());
        for b in out { *b = self.src.u8(); }
    }
}

fn firmware(d: &[u8]) {
    if let Ok(c) = fw::Container::parse(d) {
        let _ = c.is_legacy();
        for e in c.entries().take(64) { let _ = e; }
        for kind in [fw::FwType::Normal, fw::FwType::Wowlan, fw::FwType::NormalCe, fw::FwType::BbMcu0, fw::FwType::LogFormat] {
            for cut in [0u8, 1, 2, 7] {
                if let Ok(img) = c.select(kind, cut) { image(img); }
            }
        }
        for el in c.elements().take(256) { let _ = el; }
    }
    image(d);
}

fn image(d: &[u8]) {
    for secure in [None, efuse::secure_boot(0xff, 0xff), efuse::secure_boot(0x0f, 0x00), efuse::secure_boot(d.first().copied().unwrap_or(0), d.get(1).copied().unwrap_or(0))] {
        if let Ok(img) = fw::Image::parse(d, secure) {
            for s in img.sections() { let _ = s; }
            let mut out = [0u8; 2048];
            for part in [0u32, 1, 2048, 0xffff_ffff] { let _ = img.download_header(part, &mut out); }
        }
    }
}

fn efuse_maps(d: &[u8]) {
    let mut log = [0u8; efuse::LOGICAL_SIZE];
    let _ = efuse::decode_logical(d, &mut log);
    let _ = efuse::parse_logical(&log);
    let mut dav = [0u8; 16];
    let _ = efuse::decode_logical(d, &mut dav);
    let mut cap = [0u8; efuse::PHYCAP_SIZE];
    for (o, b) in cap.iter_mut().zip(d) { *o = *b; }
    let _ = efuse::parse_phycap(&cap);
    for b in d.iter().take(16) { let _ = (efuse::decode_gain(*b), efuse::efuse_version(*b)); }
}

fn events(d: &[u8]) {
    let mut acks = c2h::Acks::default();
    let mut src = Src::new(d);
    while !src.is_empty() {
        let n = (src.u8() as usize) % 96;
        let mut pkt = vec![0u8; n];
        for b in &mut pkt { *b = src.u8(); }
        if pkt.len() >= h2c::HEADER_BYTES && pkt[0] & 1 == 1 {
            let (h, _) = h2c::Header::decode(pkt[..h2c::HEADER_BYTES].try_into().unwrap());
            acks.sent(&h);
            continue;
        }
        let ev = c2h::parse(&pkt);
        acks.on_event(&ev);
        if let Some(h) = c2h::Header::decode(&pkt) { assert_eq!(c2h::Header::decode(&h.encode()), Some(h)); }
    }
    let _ = acks.outstanding();
}

fn ring(d: &[u8]) {
    let l = pcie::Layout::plan(4, 4, 4, 64, 64 << 20).expect("small layout");
    let mut chip = Chip { src: Src::new(d) };
    let mut mem = Mem { src: Src::new(d.get(d.len() / 3..).unwrap_or(&[])), bytes: l.bytes };
    let mut q = rx::RxQueue::new(&l);
    let mut rel = rx::ReleaseQueue::new(&l);
    let mut buf = vec![0u8; pcie::RX_BUF_BYTES as usize];
    for _ in 0..16 {
        q.poll(&mut chip, &mut mem, &l, &mut buf, 8, |desc, bytes| {
            assert!(bytes.len() <= desc.pkt_size as usize || bytes.len() <= pcie::RX_BUF_BYTES as usize);
            let _ = desc.pkt_type();
        });
        rel.poll(&mut chip, &mut mem, &l, |r| { let _ = r; });
    }
}

fn reader(d: &[u8]) {
    let mut chip = Chip { src: Src::new(d) };
    let mut maps = Box::new(efuse::Maps::new());
    let mut r = efuse::Reader::new();
    let mut now = 0u64;
    for _ in 0..200_000 {
        match r.advance(&mut chip, &mut maps, now) {
            Ok(Progress::Done) | Err(_) => return,
            Ok(_) => now += 1000,
        }
    }
    panic!("DRIVER_HANG: efuse reader still going after 200 s of chip time");
}

fn run(d: &[u8]) {
    let Some((&pick, rest)) = d.split_first() else { return };
    match pick % 5 { 0 => firmware(rest), 1 => efuse_maps(rest), 2 => events(rest), 3 => ring(rest), _ => reader(rest) }
}

fn seeds() -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for pick in 0..5u8 { out.push([vec![pick], vec![0u8; 256]].concat()); out.push([vec![pick], vec![0xffu8; 256]].concat()); }
    // A physical efuse map: control bytes, one block header with all four words present.
    let mut phy = vec![1u8, 0, 0, 0];
    phy.extend_from_slice(&[0x30, 0x00, 1, 2, 3, 4, 5, 6, 7, 8]);
    phy.extend(std::iter::repeat(0xff).take(64));
    out.push(phy);
    out
}

sexos_driver_fuzz::driver_target!(run, seeds);
