// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The host interface above the rings, on the simulated chip: RX buffer
//! info words and RX descriptors decoded from hand-built bytes, packets put
//! together from their segments, release reports, C2H headers and the acks
//! matched against host commands (a rejected one included), the firmware's
//! capability report over the H2C/C2H registers and what it makes of
//! `dm::RxConfig`, the interface host commands byte for byte against values
//! worked out by hand from the Linux structs, and `vif::AddInterface` in
//! Linux's order.
mod sim;
use sex_wifi_rtw::boot::FwChannel;
use sex_wifi_rtw::c2h::{self, Acked, Acks, Event};
use sex_wifi_rtw::dm::{RxAntenna, RxConfig};
use sex_wifi_rtw::h2c::Header;
use sex_wifi_rtw::hostif_regs as h;
use sex_wifi_rtw::link::{Link, LinkError, Rx};
use sex_wifi_rtw::pcie::{self, FwCmdRing, Layout};
use sex_wifi_rtw::phycap::{self, Hal, Phycap, Report};
use sex_wifi_rtw::power::{PowerOn, RTL8852C_PCIE};
use sex_wifi_rtw::regs as r;
use sex_wifi_rtw::rfk::poll_tries;
use sex_wifi_rtw::rx::{PktType, ReleaseQueue, ReleaseReport, RxDesc, RxQueue};
use sex_wifi_rtw::seq::{Progress, Sequence, Step};
use sex_wifi_rtw::vif::{self, AddInterface, Stage, Vif};
use sim::{Memory, SimChip, BUS_BASE};

const REGION: u64 = 8 << 20;
const MAC: [u8; 6] = [0x00, 0xe0, 0x4c, 0x88, 0x52, 0xc1];

fn run(chip: &mut SimChip, steps: &'static [Step]) {
    let mut p = Sequence::for_cut(steps, 1);
    let mut now = 0u64;
    while let Progress::More { wait_us } = p.advance(chip, now).unwrap() { now += wait_us.max(1) as u64; }
}

/// Rings handed to a chip whose firmware says it is up.
fn bring_up() -> (SimChip, Memory, Layout) {
    let mut chip = SimChip::new();
    let mut mem = Memory::new(REGION as usize);
    chip.attach(mem.clone());
    let l = Layout::standard(REGION).unwrap();
    let mut p = PowerOn::new(RTL8852C_PCIE);
    let mut now = 0;
    while let Progress::More { wait_us } = p.advance(&mut chip, now).unwrap() { now += wait_us as u64; }
    run(&mut chip, pcie::PRE_RINGS);
    pcie::post_rx_buffers(&mut mem, &l, BUS_BASE);
    pcie::program_rings(&mut chip, &l, BUS_BASE);
    run(&mut chip, pcie::POST_RINGS);
    chip.regs.insert(r::WCPU_FW_CTRL, 7 << r::FWDL_STS_SHIFT);
    (chip, mem, l)
}

fn link(l: &Layout) -> Link { Link::new(FwChannel { ring: FwCmdRing::new(l), layout: *l, base: BUS_BASE }) }

fn le(words: &[u32]) -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() }

#[test]
fn rx_info_word_and_descriptor_decode() {
    // rtw89_pci_rxbd_info: write size 13:0, LS bit 14, FS bit 15, tag 28:16.
    let i = pcie::rx_info(0x0123_c02c);
    assert_eq!((i.len, i.first, i.last, i.tag), (0x2c, true, true, 0x123));
    let i = pcie::rx_info(0x1fff_8000 | 0x3fff);
    assert_eq!((i.len, i.first, i.last, i.tag), (0x3fff, true, false, 0x1fff));
    assert_eq!((h::RTW89_PCI_RXBD_FS, h::RTW89_PCI_RXBD_LS, h::RTW89_PCI_RXBD_WRITE_SIZE, h::RTW89_PCI_RXBD_TAG),
        (1 << 15, 1 << 14, 0x3fff, 0x1fff << 16));

    // A short descriptor, every field rtw89_core_query_rxdesc reads set to
    // a recognisable value:
    // dword0: length 100 (13:0), MAC info valid (23), type 10 = C2H (27:24), driver info 2 (30:28).
    // dword1: PPDU type 5 (3:0), PPDU count 3 (6:4), SR (7), user 0x42 (15:8), rate 0x181 (24:16),
    //         GI/LTF 5 (27:25), bandwidth 2 (31:29, the 8852C's field).
    // dword2: free-run counter. dword3: A1 match (0), SW dec (1), HW dec (2), AMPDU (3), CRC (9), ICV (10).
    let short = le(&[100 | 1 << 23 | 10 << 24 | 2 << 28, 5 | 3 << 4 | 1 << 7 | 0x42 << 8 | 0x181 << 16 | 5 << 25 | 2 << 29,
        0xdead_beef, 1 | 1 << 1 | 1 << 2 | 1 << 3 | 1 << 9 | 1 << 10]);
    let d = RxDesc::parse(&short).unwrap();
    assert_eq!(d, RxDesc { pkt_size: 100, drv_info_size: 2, long_rxdesc: false, pkt_type: 10, mac_info_valid: true, bw: 2,
        data_rate: 0x181, gi_ltf: 5, user_id: 0x42, sr_en: true, ppdu_cnt: 3, ppdu_type: 5, free_run_cnt: 0xdead_beef,
        icv_err: true, crc32_err: true, hw_dec: true, sw_dec: true, addr1_match: true, ampdu: true, ..RxDesc::default() });
    assert_eq!(d.pkt_type(), PktType::C2h);
    // 16 descriptor bytes and 2 * 8 of driver info before the packet.
    assert_eq!((d.rxd_len(), d.payload_offset()), (16, 32));
    assert_eq!(RxDesc::parse(&short[..15]), None);

    // A long one (bit 31): dword4 frame type 2 (1:0); dword5 security CAM 0x11 (7:0), address CAM
    // 0x22 (15:8), MAC id 0x33 (23:16), payload id 5 (27:24), address CAM valid (28); dword7
    // security type 6 (20:17).
    let long = le(&[1500 | 1 << 31, 0, 0, 0, 2, 0x11 | 0x22 << 8 | 0x33 << 16 | 5 << 24 | 1 << 28, 0, 6 << 17]);
    let d = RxDesc::parse(&long).unwrap();
    assert_eq!(d, RxDesc { pkt_size: 1500, long_rxdesc: true, frame_type: 2, addr_cam_valid: true, addr_cam_id: 0x22,
        sec_cam_id: 0x11, mac_id: 0x33, rx_pl_id: 5, sec_type: 6, ..RxDesc::default() });
    assert_eq!((d.pkt_type(), d.rxd_len(), d.payload_offset()), (PktType::Wifi, 32, 32));
    // A long descriptor cut short is refused.
    assert_eq!(RxDesc::parse(&long[..16]), None);
    // Every packet type Linux names.
    let names = [PktType::Wifi, PktType::PpduStatus, PktType::ChanInfo, PktType::BbScope, PktType::F2pTxCmd, PktType::Ss2Fw,
        PktType::TxReport, PktType::TxRelHost, PktType::DfsReport, PktType::TxRelCpu, PktType::C2h, PktType::Csi,
        PktType::Cqi, PktType::H2c, PktType::Fwdl, PktType::Unknown(15)];
    for (v, name) in names.iter().enumerate() { assert_eq!(PktType::from_raw(v as u8), *name); }
}

#[test]
fn rxq_puts_packets_together() {
    let (mut chip, mut mem, l) = bring_up();
    let mut q = RxQueue::new(&l);
    let mut buf = vec![0u8; pcie::RX_BUF_BYTES as usize];
    let mut got: Vec<(RxDesc, Vec<u8>)> = Vec::new();

    // One buffer, one packet: a C2H behind a short descriptor.
    assert!(chip.deliver_packet(pcie::RXQ, 10, &[1, 2, 3, 4, 5, 6, 7, 8, 9]));
    // A frame of 700 bytes behind a long descriptor with 8 bytes of driver info, in three buffers.
    let frame: Vec<u8> = (0..700u32).map(|i| (i * 3) as u8).collect();
    let mut first = le(&[700 | 1 << 28 | 1 << 31, 0, 0, 0, 2, 0x07 << 16, 0, 0]);
    first.extend_from_slice(&[0xee; 8]);
    first.extend_from_slice(&frame[..300]);
    assert!(chip.deliver(pcie::RXQ, true, false, &first));
    assert!(chip.deliver(pcie::RXQ, false, false, &frame[300..550]));
    // A budget of two buffers: the C2H is delivered, the frame's first segment stays open.
    assert_eq!(q.poll(&mut chip, &mut mem, &l, &mut buf, 2, |d, b| got.push((*d, b.to_vec()))), 2);
    assert_eq!(got.len(), 1);
    // Its middle segment: still open (the last one has not arrived).
    assert_eq!(q.poll(&mut chip, &mut mem, &l, &mut buf, 16, |d, b| got.push((*d, b.to_vec()))), 1);
    assert_eq!(got.len(), 1);
    assert!(chip.deliver(pcie::RXQ, false, true, &frame[550..]));
    assert_eq!(q.poll(&mut chip, &mut mem, &l, &mut buf, 16, |d, b| got.push((*d, b.to_vec()))), 1);
    assert_eq!(got.len(), 2);
    assert_eq!((got[0].0.pkt_type(), got[0].0.pkt_size, got[0].1.as_slice()), (PktType::C2h, 9, &[1u8, 2, 3, 4, 5, 6, 7, 8, 9][..]));
    assert_eq!((got[1].0.pkt_type(), got[1].0.mac_id, got[1].0.frame_type), (PktType::Wifi, 7, 2));
    assert_eq!(got[1].1, frame);
    // The buffers went back: the host index register holds the driver's position.
    assert_eq!(chip.reg(pcie::RX_REGS[pcie::RXQ].idx) & 0xfff, 4);
    assert_eq!((q.stats.packets, q.stats.buffers, q.stats.out_of_order, q.stats.bad_length), (2, 4, 0, 0));
    assert_eq!(q.poll(&mut chip, &mut mem, &l, &mut buf, 16, |_, _| panic!("nothing pending")), 0);

    // A continuation with no packet open is dropped.
    got.clear();
    assert!(chip.deliver(pcie::RXQ, false, true, &[9; 40]));
    // A first segment while a packet is open drops both (Linux: "skb should not be ready before
    // first segment start"); the packet after them is fine.
    let mut open = SimChip::rx_desc(0, 500).to_vec();
    open.extend_from_slice(&[1; 100]);
    assert!(chip.deliver(pcie::RXQ, true, false, &open));
    assert!(chip.deliver_packet(pcie::RXQ, 0, &[2; 50]));
    assert!(chip.deliver(pcie::RXQ, false, true, &[3; 400]));
    assert!(chip.deliver_packet(pcie::RXQ, 1, &[4; 30]));
    assert_eq!(q.poll(&mut chip, &mut mem, &l, &mut buf, 16, |d, b| got.push((*d, b.to_vec()))), 5);
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].0.pkt_type(), got[0].1.as_slice()), (PktType::PpduStatus, &[4u8; 30][..]));
    assert_eq!(q.stats.out_of_order, 3);

    // A single buffer holding more than its descriptor announces is cut to the announced size;
    // segments that overflow the announced size are dropped; a buffer shorter than its
    // descriptor is dropped.
    got.clear();
    let mut fat = SimChip::rx_desc(0, 20).to_vec();
    fat.extend((0..64u8).map(|b| b));
    assert!(chip.deliver(pcie::RXQ, true, true, &fat));
    let mut over = SimChip::rx_desc(0, 100).to_vec();
    over.extend_from_slice(&[5; 80]);
    assert!(chip.deliver(pcie::RXQ, true, false, &over));
    assert!(chip.deliver(pcie::RXQ, false, true, &[5; 80]));
    assert!(chip.deliver(pcie::RXQ, true, true, &[0; 10]));
    assert_eq!(q.poll(&mut chip, &mut mem, &l, &mut buf, 16, |d, b| got.push((*d, b.to_vec()))), 4);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].1, (0..20u8).collect::<Vec<_>>());
    assert_eq!(q.stats.bad_length, 2);
    // Nothing is left open after the errors.
    assert!(chip.deliver_packet(pcie::RXQ, 10, &[7; 12]));
    assert_eq!(q.poll(&mut chip, &mut mem, &l, &mut buf, 16, |d, b| got.push((*d, b.to_vec()))), 1);
    assert_eq!(got[1].1, vec![7; 12]);
}

#[test]
fn release_reports_come_off_rpq() {
    let (mut chip, mut mem, l) = bring_up();
    let mut q = ReleaseQueue::new(&l);
    // struct rtw89_pci_rpp_fmt: MAC id 7:0, queue 12:8, TX status 15:13, sequence 30:16, polluted 31.
    assert_eq!(ReleaseReport::from_word(0x8123_6a07),
        ReleaseReport { seq: 0x123, qsel: 0x0a, tx_status: 3, mac_id: 7, polluted: true });
    // One buffer: a short descriptor (type 7, TX release to host) and three reports; a trailing
    // fragment shorter than a report is ignored, as in Linux.
    let mut b = SimChip::rx_desc(7, 12).to_vec();
    b.extend(le(&[0x0005_0000, 0x0006_2001, 0x7fff_e0ff]));
    b.extend_from_slice(&[0xaa, 0xbb]);
    assert!(chip.deliver(pcie::RPQ, true, true, &b));
    let mut got = Vec::new();
    assert_eq!(q.poll(&mut chip, &mut mem, &l, |r| got.push(r)), 1);
    assert_eq!(got, [
        ReleaseReport { seq: 5, qsel: 0, tx_status: 0, mac_id: 0, polluted: false },
        ReleaseReport { seq: 6, qsel: 0, tx_status: 1, mac_id: 1, polluted: false },
        ReleaseReport { seq: 0x7fff, qsel: 0, tx_status: 7, mac_id: 0xff, polluted: false },
    ]);
    assert_eq!(chip.reg(pcie::RX_REGS[pcie::RPQ].idx) & 0xfff, 1);
    // A buffer that is not a whole packet ends the round: everything pending is handed back
    // unread ("failed to release TX skbs").
    assert!(chip.deliver(pcie::RPQ, true, false, &b));
    assert!(chip.deliver(pcie::RPQ, true, true, &b));
    got.clear();
    assert_eq!(q.poll(&mut chip, &mut mem, &l, |r| got.push(r)), 2);
    assert_eq!((got.len(), q.bad_buffers, q.reports), (0, 1, 3));
    assert_eq!(chip.reg(pcie::RX_REGS[pcie::RPQ].idx) & 0xfff, 3);
}

#[test]
fn c2h_header_and_ack_bytes() {
    // struct rtw89_c2h_hdr: w0 = category (1:0) | class (7:2) | function (15:8); w1 = length (13:0).
    let hdr = c2h::Header::decode(&le(&[2 | 0x15 << 2 | 0x42 << 8 | 0xffff << 16, 0x1234 | 0xf << 28])).unwrap();
    assert_eq!(hdr, c2h::Header { category: 2, class: 0x15, func: 0x42, len: 0x1234 });
    assert_eq!(c2h::Header::decode(&[0; 7]), None);
    assert_eq!(hdr.encode().to_vec(), le(&[0x4256, 0x1234]));

    // Receive ack (MAC / INFO / function 0) for the offload config command (MAC, class 9,
    // function 0x14) with sequence 0x21: w2 = cat | class << 2 | func << 8 | seq << 16.
    let cmd = Acked { cat: 1, class: 9, func: 0x14, seq: 0x21 };
    let rec = [0x01, 0x00, 0, 0, 0x0c, 0, 0, 0, 0x25, 0x14, 0x21, 0x00];
    assert_eq!(c2h::rec_ack_packet(cmd), rec);
    assert_eq!(c2h::parse(&rec), Event::RecAck(cmd));
    // Done ack (function 1): the return code sits in 23:16 and the sequence in 31:24.
    let done = [0x01, 0x01, 0, 0, 0x0c, 0, 0, 0, 0x25, 0x14, 0x03, 0x21];
    assert_eq!(c2h::done_ack_packet(cmd, 3), done);
    assert_eq!(c2h::parse(&done), Event::DoneAck { cmd, ret: 3 });
    // The firmware log (function 2): the bytes after the header, bounded by the stated length.
    let mut log = le(&[0x0201, 8 + 5]);
    log.extend_from_slice(b"hello..");
    assert_eq!(c2h::parse(&log), Event::Log(b"hello"));
    // Anything else keeps its header: a PHY (OUTSRC) event, a MAC event of another class.
    let other = le(&[2 | 1 << 2 | 3 << 8, 12, 0xaabb_ccdd]);
    assert_eq!(c2h::parse(&other), Event::Other(c2h::Header { category: 2, class: 1, func: 3, len: 12 }, &[0xdd, 0xcc, 0xbb, 0xaa]));
    assert!(matches!(c2h::parse(&le(&[1 | 1 << 2 | 9 << 8, 8])), Event::Other(h, b) if h.class == 1 && h.func == 9 && b.is_empty()));
    // Too short for a header, or an ack without its word.
    assert_eq!(c2h::parse(&[1, 0, 0]), Event::Malformed);
    assert_eq!(c2h::parse(&rec[..10]), Event::Malformed);
    assert_eq!(c2h::parse(&done[..8]), Event::Malformed);
}

#[test]
fn acks_are_matched_against_the_commands_sent() {
    let mut a = Acks::new();
    let hdr = |func: u8, seq: u8, rec: bool, done: bool| Header { cat: 1, class: 9, func, seq, rec_ack: rec, done_ack: done };
    let cmd = |func: u8, seq: u8| Acked { cat: 1, class: 9, func, seq };
    // A command that asks for nothing is not remembered.
    a.sent(&hdr(1, 0, false, false));
    assert_eq!(a.outstanding(), 0);
    // Both acks asked: it stays until both came.
    a.sent(&hdr(0x14, 1, true, true));
    assert_eq!((a.outstanding(), a.rec_wanted, a.done_wanted), (1, 1, 1));
    a.on_event(&Event::RecAck(cmd(0x14, 1)));
    assert_eq!((a.outstanding(), a.rec_acks), (1, 1));
    a.on_event(&Event::DoneAck { cmd: cmd(0x14, 1), ret: 0 });
    assert_eq!((a.outstanding(), a.done_acks, a.rejected), (0, 1, 0));
    // The same ack again names nothing pending.
    a.on_event(&Event::DoneAck { cmd: cmd(0x14, 1), ret: 0 });
    assert_eq!(a.unmatched, 1);
    // A rejected command: a non-zero return code is counted and kept, and is not an error.
    a.sent(&hdr(0x20, 2, false, true));
    a.sent(&hdr(0x20, 3, false, true));
    a.on_event(&Event::DoneAck { cmd: cmd(0x20, 3), ret: 5 });
    assert_eq!((a.rejected, a.last_rejected), (1, Some(c2h::Rejected { cmd: cmd(0x20, 3), ret: 5 })));
    assert_eq!(a.outstanding(), 1);
    // Sequence, function and kind must all match: a receive ack for a command that asked for
    // a done ack, another sequence, another function.
    a.on_event(&Event::RecAck(cmd(0x20, 2)));
    a.on_event(&Event::DoneAck { cmd: cmd(0x20, 4), ret: 0 });
    a.on_event(&Event::DoneAck { cmd: cmd(0x21, 2), ret: 0 });
    assert_eq!((a.unmatched, a.outstanding()), (4, 1));
    // Logs and other events do not touch it.
    a.on_event(&Event::Log(b"x"));
    a.on_event(&Event::Malformed);
    assert_eq!(a.unmatched, 4);
    a.on_event(&Event::DoneAck { cmd: cmd(0x20, 2), ret: 0 });
    assert_eq!(a.outstanding(), 0);
    // More unanswered commands than the table holds: the oldest are given up and counted.
    for seq in 0..(c2h::PENDING as u8 + 3) { a.sent(&hdr(0x30, seq, true, false)); }
    assert_eq!((a.outstanding(), a.lost), (c2h::PENDING, 3));
    a.on_event(&Event::RecAck(cmd(0x30, 0)));
    assert_eq!(a.unmatched, 5);
    a.on_event(&Event::RecAck(cmd(0x30, c2h::PENDING as u8 + 2)));
    assert_eq!(a.outstanding(), c2h::PENDING - 1);
}

/// w0: message id 3 (PHY_CAP), length, RX streams in 23:16. w1: TX streams
/// in 7:0, protocol in 15:8. w3: TX antennas in 15:8, RX antennas in 23:16.
fn cap(tx_nss: u32, rx_nss: u32, tx_ant: u32, rx_ant: u32, prot: u32) -> [u32; 4] {
    [3 | 4 << 8 | rx_nss << 16 | 0x07 << 24, tx_nss | prot << 8 | 0xa5 << 16, 0x3c, 0x11 | tx_ant << 8 | rx_ant << 16 | 0x7 << 24]
}

#[test]
fn phycap_report_gives_the_antenna_setting() {
    // A plain 2x2 802.11ax card: no limits, which is the chip default the dm init assumed.
    let hal = Hal::from_report(&Report(cap(2, 2, 2, 2, 3)), false);
    assert_eq!(hal, Hal { tx_nss: 2, rx_nss: 2, antenna_tx: 0, antenna_rx: 0, tx_path_diversity: false, no_eht: true });
    assert_eq!(hal.rx_config(), RxConfig::CHIP_DEFAULT);
    // Stream counts of 0 mean the chip's own; larger ones are capped at the chip's.
    let hal = Hal::from_report(&Report(cap(0, 0, 2, 2, 3)), false);
    assert_eq!((hal.tx_nss, hal.rx_nss), (2, 2));
    let hal = Hal::from_report(&Report(cap(4, 3, 2, 2, 4)), false);
    assert_eq!((hal.tx_nss, hal.rx_nss, hal.no_eht), (2, 2, false));
    // One RX antenna: path B alone (Linux: antenna_rx = RF_B), with the reported stream count.
    let hal = Hal::from_report(&Report(cap(1, 1, 1, 1, 3)), false);
    assert_eq!((hal.antenna_tx, hal.antenna_rx, hal.tx_path_diversity), (phycap::RF_B, phycap::RF_B, false));
    assert_eq!(hal.rx_config(), RxConfig { antenna: RxAntenna::B, nss: 1 });
    // One TX stream on two antennas: TX on path B with path diversity, RX on both with 2 streams.
    let hal = Hal::from_report(&Report(cap(1, 2, 2, 2, 3)), false);
    assert_eq!((hal.tx_nss, hal.antenna_tx, hal.antenna_rx, hal.tx_path_diversity), (1, phycap::RF_B, 0, true));
    assert_eq!(hal.rx_config(), RxConfig { antenna: RxAntenna::Both, nss: 2 });
    // Two antennas but one RX stream.
    assert_eq!(Hal::from_report(&Report(cap(2, 1, 2, 2, 3)), false).rx_config(), RxConfig { antenna: RxAntenna::Both, nss: 1 });
    // The one-antenna quirk overrides the antenna counts, not the streams.
    let hal = Hal::from_report(&Report(cap(2, 2, 2, 2, 3)), true);
    assert_eq!((hal.antenna_tx, hal.antenna_rx, hal.rx_nss), (phycap::RF_B, phycap::RF_B, 2));
    assert_eq!(hal.rx_config(), RxConfig { antenna: RxAntenna::B, nss: 2 });
    // An explicit RF_A is path A alone (rtw8852c_bb_cfg_txrx_path's first branch).
    assert_eq!(Hal { antenna_rx: phycap::RF_A, ..hal }.rx_config().antenna, RxAntenna::A);
}

#[test]
fn phycap_register_exchange_follows_linux() {
    let mut chip = SimChip::new();
    chip.regs.insert(r::WCPU_FW_CTRL, 7 << r::FWDL_STS_SHIFT);
    chip.regs.insert(h::R_AX_UDM1, 0xabcd_ee12);
    chip.phycap = Some(cap(2, 1, 2, 1, 3));
    let mut p = Phycap::new(false);
    assert_eq!(p.hal(), None);
    let mut now = 0u64;
    while let Progress::More { wait_us } = p.advance(&mut chip, now).unwrap() { now += wait_us as u64; }
    // rtw89_fw_write_h2c_reg: the four data registers (function 3 = GET_FEATURE in 6:0, length
    // 1 word in 11:8, part 0 in 23:16), the H2C counter (low nibble of UDM1's second byte), the
    // trigger. rtw89_fw_read_c2h_reg: the ready byte cleared, the C2H counter (high nibble).
    assert_eq!(chip.writes, [
        (0x7140, 0x0000_0103, 4), (0x7144, 0, 4), (0x7148, 0, 4), (0x714c, 0, 4),
        (0x01f5, 0xe1, 1), (0x7160, 1, 1),
        (0x7164, 0, 1), (0x01f5, 0x11, 1),
    ]);
    assert_eq!(chip.h2creg, [[0x103, 0, 0, 0]]);
    assert_eq!(chip.reg(h::R_AX_UDM1), 0xabcd_1112);
    assert_eq!((p.h2c_counter, p.c2h_counter, p.polls), (1, 1, 1));
    assert_eq!(p.report(), Some(&Report(cap(2, 1, 2, 1, 3))));
    let hal = p.hal().unwrap();
    assert_eq!(hal, Hal { tx_nss: 2, rx_nss: 1, antenna_tx: 0, antenna_rx: phycap::RF_B, tx_path_diversity: false, no_eht: true });
    assert_eq!(hal.rx_config(), RxConfig { antenna: RxAntenna::B, nss: 1 });
    assert_eq!(p.advance(&mut chip, now), Ok(Progress::Done));
    assert_eq!(phycap::get_feature_word(0), 0x103);
    assert_eq!(phycap::get_feature_word(1), 0x1_0103);
}

#[test]
fn phycap_failures_are_named() {
    // The firmware never takes the previous register message: polled every 1 ms for 5 ms; the
    // first read after that is the last.
    let mut chip = SimChip::new();
    chip.regs.insert(h::R_AX_H2CREG_CTRL_V1, 1);
    let mut p = Phycap::new(false);
    let mut now = 0u64;
    let err = loop {
        match p.advance(&mut chip, now) {
            Ok(Progress::More { wait_us }) => { assert_eq!(wait_us, 1000); now += 1000; }
            other => break other,
        }
    };
    assert_eq!(err, Err(phycap::Error::H2cBusy(1)));
    assert_eq!(now, 6000);
    assert!(chip.writes.is_empty(), "nothing is written while the trigger is still set");

    // It takes the message but never answers: as many reads as Linux's
    // read_poll_timeout_atomic(.., 1, 1000000, ..) makes.
    let mut chip = SimChip::new();
    chip.regs.insert(r::WCPU_FW_CTRL, 7 << r::FWDL_STS_SHIFT);
    let mut p = Phycap::new(false);
    let mut waits = 0u32;
    let err = loop {
        match p.advance(&mut chip, 0) {
            Ok(Progress::More { wait_us }) => { assert_eq!(wait_us, 1); waits += 1; }
            other => break other,
        }
    };
    assert_eq!(err, Err(phycap::Error::C2hTimeout));
    assert_eq!(p.polls, poll_tries(1, 1_000_000));
    assert_eq!(waits + 1, p.polls);
    assert_eq!(chip.h2creg.len(), 1);
    // Asked again after the failure, it still says so (and does not underflow).
    assert_eq!(p.advance(&mut chip, 0), Err(phycap::Error::C2hTimeout));

    // An answer that is not the capability report (id 4).
    let mut chip = SimChip::new();
    chip.regs.insert(r::WCPU_FW_CTRL, 7 << r::FWDL_STS_SHIFT);
    chip.phycap = Some([4 | 1 << 8, 0, 0, 0]);
    let mut p = Phycap::new(false);
    assert_eq!(p.advance(&mut chip, 0), Err(phycap::Error::WrongReply(4)));
    assert_eq!(p.hal(), None);
}

/// Every interface command against bytes worked out by hand from the Linux
/// structs. Header word 0 = cat | class << 2 | func << 8 | seq << 24, word 1
/// = (8 + payload) | rec ack << 14 | done ack << 15.
#[test]
fn interface_h2c_bytes_match_linux() {
    let v = Vif::station(MAC);
    assert_eq!(v, Vif { mac_id: 0, port: 0, mac_idx: 0, phy_idx: 0, mac_addr: MAC, bssid: [0; 6], net_type: 0, self_role: 0,
        wifi_role: 1, wmm: 0, trigger: false, bss_color: 0, addr_cam_idx: 0, bssid_cam_idx: 0 });

    // struct rtw89_fw_macid_pause_grp { pause_grp[4]; mask_grp[4]; }: unpause MAC id 0 sets only
    // bit 0 of mask_grp[0] (byte 16).
    let mut want = [0u8; 32];
    want[16] = 1;
    assert_eq!(vif::macid_pause_payload(0, false), want);
    // Pause MAC id 37: group 1, bit 5, in both arrays (bytes 4 and 20).
    let mut want = [0u8; 32];
    (want[4], want[20]) = (0x20, 0x20);
    assert_eq!(vif::macid_pause_payload(37, true), want);
    // MAC (1) / FW_OFLD (9) / MACID_PAUSE (8), receive ack: 0x0825, length 40 | bit 14.
    let p = vif::macid_pause_packet(0, false, 5);
    assert_eq!(p[..8], [0x25, 0x08, 0, 0x05, 0x28, 0x40, 0, 0]);
    assert_eq!(p[8..], vif::macid_pause_payload(0, false));

    // struct rtw89_h2c_role_maintain: MAC id (7:0), self role (9:8), update mode (12:10), wifi
    // role (16:13), band (18:17), port (21:19). Station (1), client (0), create (0): 1 << 13.
    assert_eq!(vif::role_maintain_payload(&v, vif::ROLE_CREATE), [0x00, 0x20, 0x00, 0x00]);
    // Every field: MAC id 0x12, self role 2, remove (1), role 9, band 1, port 4.
    let all = Vif { mac_id: 0x12, self_role: 2, wifi_role: 9, mac_idx: 1, port: 4, ..v };
    assert_eq!(u32::from_le_bytes(vif::role_maintain_payload(&all, vif::ROLE_REMOVE)),
        0x12 | 2 << 8 | 1 << 10 | 9 << 13 | 1 << 17 | 4 << 19);
    // MAC / MEDIA_RPT (8) / FWROLE_MAINTAIN (4), done ack: 0x0421, length 12 | bit 15.
    assert_eq!(vif::role_maintain_packet(&v, vif::ROLE_CREATE, 6), [0x21, 0x04, 0, 0x06, 0x0c, 0x80, 0, 0, 0x00, 0x20, 0, 0]);

    // struct rtw89_h2c_join: MAC id (7:0), OP = disconnected (8), band (9), WMM (11:10), trigger
    // (12), port (23:21), net type (25:24), wifi role (29:26), self role (31:30).
    // Disconnected station: bit 8 and role 1 << 26.
    assert_eq!(vif::join_info_payload(&v, true), [0x00, 0x01, 0x00, 0x04]);
    let all = Vif { mac_id: 0x12, mac_idx: 1, wmm: 2, trigger: true, port: 4, net_type: 2, wifi_role: 9, self_role: 2, ..v };
    assert_eq!(u32::from_le_bytes(vif::join_info_payload(&all, false)),
        0x12 | 1 << 9 | 2 << 10 | 1 << 12 | 4 << 21 | 2 << 24 | 9 << 26 | 2 << 30);
    // MAC / MEDIA_RPT (8) / JOININFO (0), done ack: 0x0021.
    assert_eq!(vif::join_info_packet(&v, true, 7), [0x21, 0x00, 0, 0x07, 0x0c, 0x80, 0, 0, 0x00, 0x01, 0x00, 0x04]);

    // struct rtw89_h2c_addr_cam_v0, 15 words, for 00:e0:4c:88:52:c1 with no BSSID yet.
    // The address hash is the XOR of the six bytes: 0xb7.
    assert_eq!(vif::addr_hash(&MAC), 0xb7);
    let want: [u8; 60] = [
        0, 0, 0, 0,                 // w0
        0x00, 0x00, 0x20, 0x00,     // w1: entry 0, offset 0, length 0x20 (short entry)
        0x01, 0x00, 0xb7, 0x00,     // w2: valid, net type 0, no mask, SMA hash, TMA hash 0
        0, 0, 0, 0,                 // w3: BSSID CAM entry 0
        0x00, 0xe0, 0x4c, 0x88,     // w4: SMA 0..3
        0x52, 0xc1, 0x00, 0x00,     // w5: SMA 4..5, TMA 0..1
        0, 0, 0, 0,                 // w6: TMA 2..5
        0, 0, 0, 0,                 // w7
        0, 0, 0, 0,                 // w8: MAC id 0, port 0
        0x00, 0x00, 0x02, 0x00,     // w9: security mode NORMAL (2) in 17:16
        0, 0, 0, 0,                 // w10: no keys
        0, 0, 0, 0,                 // w11
        0x00, 0x00, 0x08, 0x00,     // w12: BSSID entry 0, offset 0, length 8
        0xfd, 0x00, 0x00, 0x00,     // w13: valid, match all six bytes (0x3f << 2), BSSID 0..1
        0, 0, 0, 0,                 // w14: BSSID 2..5
    ];
    assert_eq!(vif::addr_cam_payload(&v), want);
    // With every field: entry 5, BSSID entry 3, net type 2, PHY 1, port 4, trigger, MAC id 9,
    // BSS colour 0x2a, BSSID 02:11:22:33:44:55 (hash 0x02 ^ 0x11 ^ 0x22 ^ 0x33 ^ 0x44 ^ 0x55 = 0x13).
    let bssid = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    let all = Vif { addr_cam_idx: 5, bssid_cam_idx: 3, net_type: 2, phy_idx: 1, port: 4, trigger: true, mac_id: 9,
        bss_color: 0x2a, bssid, ..v };
    let w: Vec<u32> = vif::addr_cam_payload(&all).chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    assert_eq!(w, [0, 5 | 0x20 << 16, 1 | 2 << 1 | 1 << 7 | 0xb7 << 16 | 0x13 << 24, 3, 0x884c_e000, 0x1102_c152, 0x5544_3322, 0,
        9 | 4 << 8 | 4 << 11 | 1 << 14, 2 << 16, 0, 0, 3 | 8 << 16, 1 | 1 << 1 | 0x3f << 2 | 0x2a << 8 | 0x02 << 16 | 0x11 << 24,
        0x5544_3322]);
    // MAC / ADDR_CAM_UPDATE (6) / ADDR_CAM_UPD (0), done ack: 0x0019, length 68.
    let p = vif::addr_cam_packet(&v, 8);
    assert_eq!(p[..8], [0x19, 0x00, 0, 0x08, 0x44, 0xc0, 0, 0]);
    assert_eq!(p[8..], want);

    // The CMAC table defaults, 68 bytes: word 0 = MAC id | operation (bit 7); the three fields
    // set to 0 leave only their mask bits: word 9 bit 21 (MGQ_RPT_EN), word 15 bits 19:18
    // (DOPPLER_CTRL) and 27:24 (TXPWR_TOLERENCE).
    let mut want = [0u8; 68];
    want[0] = 0x80;
    want[36..40].copy_from_slice(&[0x00, 0x00, 0x20, 0x00]);
    want[60..64].copy_from_slice(&[0x00, 0x00, 0x0c, 0x0f]);
    assert_eq!(vif::default_cmac_tbl_payload(0), want);
    assert_eq!(vif::default_cmac_tbl_payload(0x45)[0], 0xc5);
    // MAC / FR_EXCHG (5) / CCTLINFO_UD_V1 (0xa), done ack: 0x0a15, length 76.
    let p = vif::default_cmac_tbl_packet(0, 9);
    assert_eq!(p[..8], [0x15, 0x0a, 0, 0x09, 0x4c, 0x80, 0, 0]);
    assert_eq!(p[8..], want);
}

/// Runs an `AddInterface` to its end, reading RXQ after every step.
fn add(chip: &mut SimChip, mem: &mut Memory, link: &mut Link, a: &mut AddInterface) -> Result<u64, vif::Error> {
    let mut buf = vec![0u8; pcie::RX_BUF_BYTES as usize];
    let mut now = 0u64;
    loop {
        let step = a.advance(chip, mem, link, now);
        link.poll_rx(chip, mem, &mut buf, 64, |_| {});
        match step? {
            Progress::Done => return Ok(now),
            Progress::More { wait_us } => now += wait_us as u64,
        }
    }
}

#[test]
fn add_interface_runs_in_linux_order() {
    let (mut chip, mut mem, l) = bring_up();
    chip.fw_acks = true;
    chip.regs.insert(h::R_AX_CMAC_FUNC_EN, h::B_AX_CMAC_EN);
    let mut link = link(&l);
    link.seq = 0x31;
    let mut a = AddInterface::new(Vif::station(MAC), false).unwrap();
    assert_eq!(a.stage(), Stage::PortFuncSw);
    let before = chip.writes.len();
    let cmds_before = chip.fwcmds.len();
    let took = add(&mut chip, &mut mem, &mut link, &mut a).unwrap();
    assert!(a.done() && !a.port_was_on);
    // Only BCN_ERLY_SET_DLY (20 us) is waited for.
    assert_eq!(took, 20);
    let ring_idx = pcie::TX_REGS[pcie::CH12].idx;
    let rxq_idx = pcie::RX_REGS[pcie::RXQ].idx;
    let writes: Vec<(u32, u32, u8)> = chip.writes[before..].iter().copied().filter(|w| w.0 != ring_idx && w.0 != rxq_idx).collect();
    // rtw89_mac_port_update on a port that was off (every register 0 before), then
    // rtw89_mac_dmac_tbl_init and rtw89_mac_cmac_tbl_init for MAC id 0.
    assert_eq!(writes, [
        (0xc400, 0, 4),             // tx_rpt off
        (0xc400, 0, 4),             // rx_rpt off
        (0xc400, 0, 4),             // net type 0
        (0xc400, 0, 4),             // bcn_prct off
        (0xc400, 0, 4),             // rx_sw off
        (0xc400, 0, 4),             // rx_sync off
        (0xc400, 0, 4),             // tx_sw off
        (0xc414, 100, 4),           // bcn_intv: BCN_INTERVAL
        (0xc590, 0, 1),             // hiq_win 0
        (0xca08, 0x03, 1),          // hiq_dtim: UPD_HGQMD | UPD_TIMIE
        (0xc426, 0, 2),             // DTIM period 0
        (0xc63c, 0, 4),             // hiq_drop
        (0xc404, 2, 4),             // bcn_setup_time
        (0xc404, 200 << 16 | 2, 4), // bcn_hold_time
        (0xc408, 0, 4),             // bcn_mask_area
        (0xc40e, 5, 2),             // tbtt_early
        (0xc412, 0x0100, 2),        // tbtt_agg
        (0xc6a0, 0, 4),             // bss_color
        (0xc568, 0, 4),             // mbssid
        (0xc400, 0x4, 4),           // func_en
        (0xc40c, 5 << 16 | 160, 4), // bcn_early (the word also holds TBTT early)
        (0xce84, 0, 4),             // bcn_psr_rpt
        (0x0c04, 0x1880_0000, 4), (0x4_0000, 0, 4), (0x0c04, 0x1880_0004, 4), (0x4_0000, 0, 4),
        (0x0c04, 0x1880_0008, 4), (0x4_0000, 0, 4), (0x0c04, 0x1880_000c, 4), (0x4_0000, 0, 4),
        (0x0c04, 0x1884_0000, 4), (0x4_0000, 0x4, 4), (0x4_0004, 0x400a_0004, 4), (0x4_0008, 0, 4), (0x4_000c, 0, 4),
        (0x4_0010, 0, 4), (0x4_0014, 0x0e43_000b, 4), (0x4_0018, 0, 4), (0x4_001c, 0x000b_8109, 4),
    ]);
    // The registers are all written before the first host command.
    let first_cmd = chip.writes[before..].iter().position(|w| w.0 == ring_idx).unwrap();
    assert_eq!(chip.writes[before..before + first_cmd].iter().filter(|w| w.0 != rxq_idx).count(), writes.len());
    // The five commands, in rtw89_mac_vif_init's order, on the running sequence number.
    let cmds: Vec<(Header, Vec<u8>)> = chip.fwcmds[cmds_before..].iter().map(|(w0, p)| {
        assert_eq!(w0 >> 24, 13);
        let (hd, total) = Header::decode(&p[..8].try_into().unwrap());
        assert_eq!(total, p.len());
        (hd, p[8..].to_vec())
    }).collect();
    let v = Vif::station(MAC);
    let want: [(u8, u8, bool, bool, Vec<u8>); 5] = [
        (0x9, 0x8, true, false, vif::macid_pause_payload(0, false).to_vec()),
        (0x8, 0x4, false, true, vif::role_maintain_payload(&v, vif::ROLE_CREATE).to_vec()),
        (0x8, 0x0, false, true, vif::join_info_payload(&v, true).to_vec()),
        (0x6, 0x0, false, true, vif::addr_cam_payload(&v).to_vec()),
        (0x5, 0xa, false, true, vif::default_cmac_tbl_payload(0).to_vec()),
    ];
    assert_eq!(cmds.len(), 5);
    for (n, ((hd, p), (class, func, rec, done, payload))) in cmds.iter().zip(want.iter()).enumerate() {
        let seq = 0x31 + n as u8;
        // Sequence 0x34 is a multiple of 4: Linux asks for the receive ack there too.
        assert_eq!(*hd, Header { cat: 1, class: *class, func: *func, seq, rec_ack: *rec || seq % 4 == 0, done_ack: *done });
        assert_eq!(p, payload);
    }
    assert_eq!((a.h2c_sent, link.seq, link.sent), (5, 0x36, 5));
    // The firmware's acks came back and all matched.
    assert_eq!((link.acks.rec_wanted, link.acks.rec_acks, link.acks.done_wanted, link.acks.done_acks), (2, 2, 4, 4));
    assert_eq!((link.acks.outstanding(), link.acks.unmatched, link.acks.rejected, link.acks.lost), (0, 0, 0, 0));
    assert_eq!(a.advance(&mut chip, &mut mem, &mut link, took), Ok(Progress::Done));
}

#[test]
fn add_interface_switches_a_running_port_off_first() {
    let (mut chip, mut mem, l) = bring_up();
    chip.regs.insert(h::R_AX_CMAC_FUNC_EN, h::B_AX_CMAC_EN);
    // Every port register all ones: the port is running, and every field must come out right.
    for reg in [0xc400, 0xc404, 0xc408, 0xc40c, 0xc410, 0xc414, 0xc424, 0xc434, 0xc568, 0xc590, 0xc63c, 0xc6a0, 0xca08, 0xce84] {
        chip.regs.insert(reg, 0xffff_ffff);
    }
    let mut link = link(&l);
    // A secure-boot firmware keeps the DMAC / CMAC table entries to itself.
    let mut a = AddInterface::new(Vif::station(MAC), true).unwrap();
    let before = chip.writes.len();
    let took = add(&mut chip, &mut mem, &mut link, &mut a).unwrap();
    assert!(a.port_was_on);
    // msleep(beacon_int + 1) with no beacon interval yet, then BCN_ERLY_SET_DLY.
    assert_eq!(took, 1000 + 20);
    // rtw89_mac_port_cfg_func_sw: function and BRK_SETUP off, TSF reset, beacon counter 0.
    assert_eq!(chip.writes[before..before + 3], [(0xc400, 0xfffe_fffb, 4), (0xc400, 0xfffe_fffb, 4), (0xc434, 0, 4)]);
    // PORT_CFG: reports (1:0), TSF update (3), BSSID filter (4), net type (11:10), beacon TX
    // (12), TBTT prohibit (13), BRK_SETUP (16) clear; function (2) on again.
    assert_eq!(chip.reg(0xc400), 0xffff_ffff & !(0x3 | 1 << 3 | 1 << 4 | 0x3 << 10 | 1 << 12 | 1 << 13 | 1 << 16));
    assert_eq!(chip.reg(0xc404), 0xf0c8_ff02, "TBTT hold 200 (27:16), setup 2 (7:0)");
    assert_eq!(chip.reg(0xc408), 0xf000_ffff, "beacon mask area 0 (27:16)");
    assert_eq!(chip.reg(0xc40c), 0xf005_f0a0, "TBTT early 5 (27:16 of the word), beacon early 160 (11:0)");
    assert_eq!(chip.reg(0xc410), 0x01ff_ffff, "TBTT aggregation 1 (31:24 of the word)");
    assert_eq!(chip.reg(0xc414), 0xffff_0064, "beacon interval 100 (15:0)");
    assert_eq!(chip.reg(0xc424), 0x00ff_ffff, "DTIM period 0 (31:24 of the word)");
    assert_eq!(chip.reg(0xc568), 0xff00_0001, "MBSSID bits 23:1 clear");
    assert_eq!(chip.reg(0xc590), 0xffff_ff00, "high-queue window 0");
    assert_eq!(chip.reg(0xc63c), 0xfffe_fffe, "port 0 drop (16) and bit 0 clear");
    assert_eq!(chip.reg(0xc6a0), 0xffff_ffc0, "BSS colour 0 (5:0)");
    assert_eq!(chip.reg(0xca08), 0xffff_ffff);
    assert_eq!(chip.reg(0xce84), 0xffff_f800, "beacon AID 0 (10:0)");
    // No table writes on a secure-boot part.
    assert!(!chip.writes[before..].iter().any(|w| w.0 == 0x0c04 || (0x4_0000..0x4_0020).contains(&w.0)));
    assert_eq!(a.h2c_sent, 5);
}

#[test]
fn add_interface_failures_are_named() {
    let (mut chip, mut mem, l) = bring_up();
    // Only the first station interface exists so far.
    assert_eq!(AddInterface::new(Vif { port: 1, ..Vif::station(MAC) }, false).err(), Some(vif::Error::Unsupported));
    assert_eq!(AddInterface::new(Vif { mac_id: 1, ..Vif::station(MAC) }, false).err(), Some(vif::Error::Unsupported));
    // CMAC 0 off (the start never ran): rtw89_mac_check_mac_en refuses before any command.
    chip.regs.insert(h::R_AX_CMAC_FUNC_EN, 0);
    let mut link = link(&l);
    let mut a = AddInterface::new(Vif::station(MAC), false).unwrap();
    assert_eq!(add(&mut chip, &mut mem, &mut link, &mut a), Err(vif::Error::CmacOff(0)));
    assert_eq!((a.stage(), link.sent), (Stage::MacidPause, 0));
    for dead in [0xeaea_eaea, 0xdead_beef] {
        chip.regs.insert(h::R_AX_CMAC_FUNC_EN, dead);
        assert_eq!(a.advance(&mut chip, &mut mem, &mut link, 0), Err(vif::Error::CmacOff(dead)));
    }
    // The firmware stops taking commands: named with the stage after the ring stayed full.
    chip.regs.insert(h::R_AX_CMAC_FUNC_EN, h::B_AX_CMAC_EN);
    chip.ch12_budget = Some(0);
    for _ in 0..255 { assert_eq!(link.send(&mut chip, &mut mem, 0, &[0u8; 8]), Ok(true)); }
    assert_eq!(a.advance(&mut chip, &mut mem, &mut link, 0), Ok(Progress::More { wait_us: 100 }));
    assert_eq!(a.advance(&mut chip, &mut mem, &mut link, 99_999), Ok(Progress::More { wait_us: 100 }));
    assert_eq!(a.advance(&mut chip, &mut mem, &mut link, 100_000), Err(vif::Error::Link(Stage::MacidPause, LinkError::Stalled)));
}

#[test]
fn link_classifies_what_arrives() {
    let (mut chip, mut mem, l) = bring_up();
    let mut link = link(&l);
    let mut buf = vec![0u8; pcie::RX_BUF_BYTES as usize];
    assert!(chip.deliver_packet(pcie::RXQ, 0, &[0x80, 0x00, 1, 2, 3]));
    assert!(chip.deliver_packet(pcie::RXQ, 1, &[9; 16]));
    assert!(chip.deliver_log(b"fw: hello"));
    assert!(chip.deliver_packet(pcie::RXQ, 6, &[0; 4]));
    assert!(chip.deliver_c2h(&c2h::done_ack_packet(Acked { cat: 1, class: 9, func: 0x14, seq: 0 }, 0)));
    let mut seen = Vec::new();
    let n = link.poll_rx(&mut chip, &mut mem, &mut buf, 64, |rx| seen.push(match rx {
        Rx::Frame(d, b) => format!("frame {} {:?}", d.pkt_size, b),
        Rx::PpduStatus(d, b) => format!("ppdu {} {}", d.pkt_size, b.len()),
        Rx::C2h(Event::Log(t)) => format!("log {}", core::str::from_utf8(t).unwrap()),
        Rx::C2h(ev) => format!("c2h {ev:?}"),
        Rx::Unhandled(d) => format!("unhandled {:?}", d.pkt_type()),
    }));
    assert_eq!(n, 5);
    assert_eq!(seen, ["frame 5 [128, 0, 1, 2, 3]", "ppdu 16 16", "log fw: hello", "unhandled TxReport",
        "c2h DoneAck { cmd: Acked { cat: 1, class: 9, func: 20, seq: 0 }, ret: 0 }"]);
    // The done ack named a command this link never sent.
    assert_eq!(link.acks.unmatched, 1);
}
