// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
mod sim;
use sex_wifi_rtw::fw::{Container, FwType, Image};
use sex_wifi_rtw::h2c::{self, Header, SectionPackets};
use sex_wifi_rtw::pcie::{self, FwCmdRing, Layout, LayoutError, RxRing, TxError};
use sex_wifi_rtw::power::{PowerOn, Progress, RTL8852C_PCIE};
use sex_wifi_rtw::seq::{Failure, Sequence, Step};
use sim::{Memory, SimChip, BUS_BASE};

const REGION: u64 = 8 << 20;

fn run(chip: &mut SimChip, steps: &'static [Step], cut: u8) -> Result<(), sex_wifi_rtw::seq::Error> {
    let mut p = Sequence::for_cut(steps, cut);
    let mut now = 0u64;
    loop {
        match p.advance(chip, now)? {
            Progress::Done => return Ok(()),
            Progress::More { wait_us } => now += wait_us.max(1) as u64,
        }
    }
}

fn layout() -> Layout { Layout::standard(REGION).unwrap() }

/// Power on, set the host interface up and hand the rings to the chip.
fn bring_up(cut: u8) -> (SimChip, Memory, Layout) {
    let mut chip = SimChip::new();
    let mut mem = Memory::new(REGION as usize);
    chip.attach(mem.clone());
    let l = layout();
    let mut p = PowerOn::new(RTL8852C_PCIE);
    let mut now = 0;
    while let Progress::More { wait_us } = p.advance(&mut chip, now).unwrap() { now += wait_us as u64; }
    run(&mut chip, pcie::PRE_RINGS, cut).unwrap();
    pcie::post_rx_buffers(&mut mem, &l, BUS_BASE);
    pcie::program_rings(&mut chip, &l, BUS_BASE);
    run(&mut chip, pcie::POST_RINGS, cut).unwrap();
    (chip, mem, l)
}

#[test]
fn layout_fits_and_never_overlaps() {
    let l = layout();
    assert!(l.bytes <= REGION, "{} bytes", l.bytes);
    let mut spans: Vec<(u64, u64)> = (0..13).map(|c| (l.tx_ring[c], l.tx_len[c] as u64 * 8)).collect();
    for q in 0..2 {
        spans.push((l.rx_ring[q], l.rx_len[q] as u64 * 8));
        spans.push((l.rx_buf[q], l.rx_buffer(q, l.rx_len[q]) - l.rx_buf[q]));
    }
    spans.push((l.fwcmd_buf, 256 * pcie::FWCMD_BUF_BYTES as u64));
    spans.sort();
    for w in spans.windows(2) { assert!(w[0].0 + w[0].1 <= w[1].0, "{w:?} overlap"); }
    assert!(l.tx_ring.iter().all(|o| o % 256 == 0) && l.rx_buf.iter().all(|o| o % 4096 == 0));
    assert_eq!(l.tx_len, [256; 13]);
    assert_eq!(l.rx_len, [256; 2]);
    assert_eq!(l.rx_buf_bytes, [pcie::RX_BUF_BYTES; 2]);
    assert!(matches!(Layout::standard(4 << 20), Err(LayoutError::TooSmall { .. })));
    assert_eq!(Layout::plan(0, 128, 64, 2048, REGION), Err(LayoutError::RingLength));
    assert_eq!(Layout::plan(64, 4096, 64, 2048, REGION), Err(LayoutError::RingLength));
}

#[test]
fn host_interface_and_rings_programmed() {
    let (chip, _mem, l) = bring_up(1);
    for ch in 0..13 {
        let t = pcie::TX_REGS[ch];
        let bus = BUS_BASE + l.tx_ring[ch];
        assert_eq!(chip.reg(t.desa), bus as u32, "ch {ch}");
        assert_eq!(chip.reg(t.desa + 4), (bus >> 32) as u32);
        let num = (chip.reg(t.num & !3) >> ((t.num & 2) * 8)) as u16;
        assert_eq!(num, l.tx_len[ch]);
        let (s, max, min) = pcie::BD_RAM[ch];
        assert_eq!(chip.reg(t.bdram), s as u32 | (max as u32) << 8 | (min as u32) << 16);
    }
    for q in 0..2 {
        let x = pcie::RX_REGS[q];
        assert_eq!(chip.reg(x.desa), (BUS_BASE + l.rx_ring[q]) as u32);
    }
    assert_eq!(chip.reg(0x1334), 0x0302_0100);
    assert_eq!(chip.reg(0x1340), 0x0f0e_0d0c);
    let cfg = chip.reg(pcie::HAXI_INIT_CFG1);
    assert_eq!(cfg & (pcie::TXHCI_EN | pcie::RXHCI_EN), pcie::TXHCI_EN | pcie::RXHCI_EN);
    assert_eq!(cfg & (pcie::STOP_AXI_MST | pcie::RXBD_MODE_SEP | pcie::RST_BDRAM), 0);
    assert_eq!(cfg & 0x303, 0x102, "tx burst 256B, rx burst 128B");
    assert_eq!(cfg >> 24, 0x11, "WD intervals 256 ns");
    assert_eq!(chip.reg(pcie::HAXI_DMA_STOP1) & pcie::STOP_TX_ALL1, pcie::STOP_TX_ALL1 & !pcie::STOP_CH12, "only CH12 open");
    assert_eq!(chip.reg(pcie::HAXI_DMA_STOP2), 3);
    assert_eq!(chip.reg(pcie::HAXI_EXP_CTRL) & 7, 7);
    assert_eq!(chip.reg(pcie::PCIE_PS_CTRL) & 0x44, 0x40);
    for t in [0x3104, 0x3110, 0x311c] { assert_eq!(chip.reg(t), 72_000); }
    assert_eq!(chip.reg(pcie::HCI_BG_CTRL), 0, "A-cut fix skipped on B-cut");
    // Rings written only after DMA was stopped and the indexes cleared.
    let pos = |off: u32| chip.writes.iter().position(|w| w.0 == off).unwrap();
    assert!(pos(pcie::TXBD_RWPTR_CLR1) < pos(pcie::TX_REGS[0].desa));
    assert!(pos(pcie::TX_REGS[0].desa) < chip.writes.iter().rposition(|w| w.0 == pcie::HAXI_INIT_CFG1).unwrap());
}

#[test]
fn a_cut_gets_its_pcie_fixes() {
    let (chip, _, _) = bring_up(0);
    assert_eq!(chip.reg(pcie::HCI_BG_CTRL), 1 << 4);
    assert_eq!(chip.reg(sex_wifi_rtw::regs::SYS_SDIO_CTRL) & (1 << 13), 1 << 13);
}

#[test]
fn stuck_dma_names_its_step() {
    let mut chip = SimChip::new();
    chip.dma_stuck = true;
    let e = run(&mut chip, pcie::PRE_RINGS, 1).unwrap_err();
    assert_eq!((e.name, e.failure), ("tx dma idle", Failure::Timeout));
}

/// One busy channel out of several must still block the ring reset (rtw89
/// waits for `(busy & check) == 0`, not for "not all busy").
#[test]
fn one_busy_channel_blocks_ring_reset() {
    for (reg, val, step) in [
        (pcie::HAXI_DMA_BUSY1, 1u32 << 18, "tx dma idle"),
        (pcie::HAXI_DMA_BUSY2, 1, "ch10/11 idle"),
        (pcie::HAXI_DMA_BUSY2, 2, "ch10/11 idle"),
        (pcie::HAXI_DMA_BUSY3, 2, "rx dma idle"),
    ] {
        let mut chip = SimChip::new();
        chip.busy.insert(reg, val);
        let e = run(&mut chip, pcie::PRE_RINGS, 1).unwrap_err();
        assert_eq!((e.name, e.failure), (step, Failure::Timeout), "busy {reg:#x}={val:#x}");
        assert!(!chip.writes.iter().any(|w| w.0 == pcie::TXBD_RWPTR_CLR1), "indexes cleared while DMA busy");
    }
}

#[test]
fn firmware_commands_reach_the_chip_in_order() {
    let (mut chip, mut mem, l) = bring_up(1);
    let mut ring = FwCmdRing::new(&l);
    for i in 0..600u32 {
        let payload: Vec<u8> = (0..(i % 50 + 1)).map(|b| (b + i) as u8).collect();
        ring.send(&mut chip, &mut mem, &l, BUS_BASE, &payload, i % 2 == 0).unwrap();
        assert_eq!(chip.fwcmds.last().unwrap().1, payload);
        assert_eq!(chip.fwcmds.last().unwrap().0 >> 24, if i % 2 == 0 { 14 } else { 13 });
    }
    
    assert_eq!(chip.fwcmds.len(), 600, "ring of 256 wrapped twice");
    assert_eq!(ring.sent, 600);
    assert_eq!(ring.send(&mut chip, &mut mem, &l, BUS_BASE, &[0; 2040], false), Err(TxError::TooLong(2040)));
}

#[test]
fn full_ring_is_refused_not_overwritten() {
    let (mut chip, mut mem, l) = bring_up(1);
    chip.regs.insert(pcie::HAXI_DMA_STOP1, chip.reg(pcie::HAXI_DMA_STOP1) | pcie::STOP_CH12);
    let mut ring = FwCmdRing::new(&l);
    for _ in 0..255 { ring.send(&mut chip, &mut mem, &l, BUS_BASE, &[1, 2, 3], false).unwrap(); }
    assert_eq!(ring.send(&mut chip, &mut mem, &l, BUS_BASE, &[4], false), Err(TxError::Full));
    assert!(chip.fwcmds.is_empty());
    // The chip starts taking commands again: room comes back.
    let v = chip.reg(pcie::HAXI_DMA_STOP1) & !pcie::STOP_CH12;
    sex_wifi_rtw::Mmio::write32(&mut chip, pcie::HAXI_DMA_STOP1, v);
    assert_eq!(chip.fwcmds.len(), 255);
    ring.send(&mut chip, &mut mem, &l, BUS_BASE, &[4], false).unwrap();
    assert_eq!(chip.fwcmds.len(), 256);
}

#[test]
fn rx_queue_reads_and_returns_buffers() {
    let (mut chip, mut mem, l) = bring_up(1);
    let mut rxq = RxRing::new(&l, pcie::RXQ);
    let mut scratch = vec![0u8; pcie::RX_BUF_BYTES as usize];
    let mut seen = Vec::new();
    for round in 0..5u8 {
        for k in 0..100u8 {
            let p: Vec<u8> = vec![round ^ k; 60 + k as usize];
            assert!(chip.deliver(pcie::RXQ, true, true, &p));
        }
        let n = rxq.drain(&mut chip, &mut mem, &l, &mut scratch, 1000, |info, bytes| {
            assert!(info.first && info.last);
            seen.push(bytes.to_vec());
        });
        assert_eq!(n, 100);
    }
    assert_eq!(seen.len(), 500);
    assert_eq!(seen[499], vec![4 ^ 99; 159]);
    // Without draining, the chip stops one short of the host's position.
    let mut taken = 0;
    while chip.deliver(pcie::RXQ, true, true, &[7; 10]) { taken += 1; }
    assert_eq!(taken, 255);
    assert_eq!(rxq.drain(&mut chip, &mut mem, &l, &mut scratch, 10, |_, _| {}), 10);
    assert!(chip.deliver(pcie::RXQ, true, true, &[8; 10]));
}

#[test]
fn h2c_header_round_trips() {
    let h = Header { cat: 1, class: 3, func: 0x42, seq: 0x9a, rec_ack: true, done_ack: false };
    let b = h.encode(100);
    // Linux H2C_HDR_*: the ack requests sit in word 1 (bits 14 and 15), next
    // to the total length, not in word 0 (where bits 15:8 are the function).
    assert_eq!(u32::from_le_bytes(b[..4].try_into().unwrap()), 1 | 3 << 2 | 0x42 << 8 | 0x9a << 24);
    assert_eq!(u32::from_le_bytes(b[4..].try_into().unwrap()), 108 | 1 << 14);
    assert_eq!(Header::decode(&b), (h, 108));
    let d = Header { cat: 2, class: 9, func: 0x01, seq: 3, rec_ack: false, done_ack: true };
    let b = d.encode(4);
    assert_eq!(u32::from_le_bytes(b[..4].try_into().unwrap()), 2 | 9 << 2 | 1 << 8 | 3 << 24);
    assert_eq!(u32::from_le_bytes(b[4..].try_into().unwrap()), 12 | 1 << 15);
    assert_eq!(Header::decode(&b), (d, 12));
}

fn test_image() -> Vec<u8> {
    let mut v = vec![0u8; 32];
    v[24..28].copy_from_slice(&(3u32 << 8).to_le_bytes());
    for (t, len) in [(2u32, 5000u32), (9, 960), (1, 100)] {
        v.extend_from_slice(&0x0010_0000u32.to_le_bytes());
        v.extend_from_slice(&(len | t << 24).to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
    }
    for (i, len) in [5000usize, 960, 100].iter().enumerate() { v.extend((0..*len).map(|b| (b * 7 + i) as u8)); }
    v
}

#[test]
fn download_packets() {
    let raw = test_image();
    let img = Image::parse(&raw, None).unwrap();
    let mut out = vec![0u8; 4096];
    let n = h2c::fwdl_header_packet(&img, 2020, 0, &mut out).unwrap();
    assert_eq!(n, 8 + 32 + 3 * 16);
    let (h, total) = Header::decode(&out[..8].try_into().unwrap());
    assert_eq!((h.cat, h.class, h.func, total), (1, 3, 0, n));
    assert_eq!(u32::from_le_bytes(out[8 + 28..8 + 32].try_into().unwrap()) & 0xffff, 2020);
    let mut p = SectionPackets::new(&img, 2020);
    assert_eq!(p.remaining(), 3 + 1 + 1);
    let mut sizes = Vec::new();
    while let Some(n) = p.next_into(&mut out) { sizes.push(n); }
    assert_eq!(sizes, [2020, 2020, 960, 960, 100]);
    assert_eq!(p.remaining(), 0);
}

/// The whole real firmware goes down the CH12 ring and arrives intact.
#[test]
fn real_firmware_streams_through_the_ring() {
    let Ok(dir) = std::env::var("SEXOS_RTW_FIRMWARE_DIR") else { eprintln!("[gate.wifi.rtw] real firmware not fetched; skipped"); return };
    let data = std::fs::read(format!("{dir}/rtw8852c_fw-2.bin")).unwrap();
    let raw = Container::parse(&data).unwrap().select(FwType::Normal, 1).unwrap();
    let img = Image::parse(raw, None).unwrap();
    let (mut chip, mut mem, l) = bring_up(1);
    let mut ring = FwCmdRing::new(&l);
    let mut buf = vec![0u8; 2048];
    let n = h2c::fwdl_header_packet(&img, 2020, 0, &mut buf).unwrap();
    ring.send(&mut chip, &mut mem, &l, BUS_BASE, &buf[..n], false).unwrap();
    let mut packets = SectionPackets::new(&img, 2020);
    let expect = packets.remaining();
    while let Some(n) = packets.next_into(&mut buf) {
        ring.send(&mut chip, &mut mem, &l, BUS_BASE, &buf[..n], true).unwrap();
    }
    assert_eq!(chip.fwcmds.len(), 1 + expect);
    let sent: Vec<u8> = chip.fwcmds[1..].iter().flat_map(|c| c.1.clone()).collect();
    let want: Vec<u8> = img.sections().iter().filter(|s| !s.ignore).flat_map(|s| s.body.to_vec()).collect();
    assert_eq!(sent, want);
    println!("[gate.wifi.rtw.fwdl] packets={} bytes={}", chip.fwcmds.len(), sent.len());
}
