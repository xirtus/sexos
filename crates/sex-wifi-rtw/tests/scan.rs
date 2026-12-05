// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The firmware-offloaded scan (`scan`, `scan_chan`, `ppdu`): the host
//! commands byte for byte against values worked out by hand from the Linux
//! structs (rtw89 at 007722b8211f: `rtw89_h2c_chinfo_elem`,
//! `rtw89_h2c_scanofld`, the packet offload word, `ieee80211_probereq_get`),
//! the scan events and packet offload answers, the channel list rules
//! (dwell times, passive / DFS, 6 GHz PSC), the default channel list of the
//! world domain, the PPDU status RSSI, and whole scans on the simulated
//! chip: templates, list, start, events, frames with channel and signal,
//! the operating channel restored, the chip state put back, abort and the
//! failure paths.
mod sim;
use sex_wifi_rtw::boot::Boot;
use sex_wifi_rtw::c2h;
use sex_wifi_rtw::chan::{Band, Bw, Chan};
use sex_wifi_rtw::channel::{self, ChannelState, Inputs, SetChannel};
use sex_wifi_rtw::dm;
use sex_wifi_rtw::efuse;
use sex_wifi_rtw::fw::Image;
use sex_wifi_rtw::hostif_regs as h;
use sex_wifi_rtw::init_regs::DEFAULT_AX_RX_FLTR;
use sex_wifi_rtw::pcie::{self, Layout};
use sex_wifi_rtw::phy::{Store, Tables};
use sex_wifi_rtw::ppdu;
use sex_wifi_rtw::regs as r;
use sex_wifi_rtw::rx::RxDesc;
use sex_wifi_rtw::scan::{self, ChInfo, ChipState, HwScan, ListInputs, Ofld, Out, Outcome, PktLists, Reason, Request,
    ScanChannel, ScanNotify, ScanOption, Step};
use sex_wifi_rtw::scan_chan::{self, Policy, RegRule};
use sex_wifi_rtw::scan_regs as s;
use sex_wifi_rtw::seq::Progress;
use sex_wifi_rtw::start::{self, Config, Start};
use sex_wifi_rtw::txpwr;
use sex_wifi_rtw::vif::{self, AddInterface, Vif};
use sim::{AirFrame, Memory, SimChip, BUS_BASE};

const MAC: [u8; 6] = [0x00, 0xe0, 0x4c, 0x88, 0x52, 0xc1];
const BB: u32 = 0x1_0000;

fn le(words: &[u32]) -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() }
fn ch(band: Band, c: u8) -> ScanChannel { ScanChannel { band, ch: c, no_ir: false, radar: false } }

#[test]
fn probe_request_and_packet_offload_bytes() {
    let mut t = [0u8; 64];
    let n = scan::probe_req(&MAC, b"", &[&[1, 2, 3], &[4]], &mut t).unwrap();
    let mut want = vec![0x40, 0x00, 0, 0];
    want.extend([0xff; 6]);
    want.extend(MAC);
    want.extend([0xff; 6]);
    want.extend([0, 0, 0, 0, 1, 2, 3, 4]);
    assert_eq!(&t[..n], &want[..]);
    let n2 = scan::probe_req(&MAC, b"home", &[], &mut t).unwrap();
    assert_eq!(&t[24..n2], &[0, 4, b'h', b'o', b'm', b'e']);
    assert!(scan::probe_req(&MAC, &[0; 33], &[], &mut t).is_none());

    // Add id 3 with the 30-byte template, sequence 5: MAC / FW_OFLD (9) /
    // PACKET_OFLD (1), both acks, length 8 + 4 + 30 = 42; word: id 3, op
    // ADD 0, length 30.
    let mut out = [0u8; 64];
    let m = scan::pkt_offload_add_packet(3, &want, 5, &mut out).unwrap();
    assert_eq!(m, 42);
    assert_eq!(&out[..12], &[0x25, 0x01, 0x00, 0x05, 0x2a, 0xc0, 0, 0, 0x03, 0x00, 0x1e, 0x00]);
    assert_eq!(&out[12..42], &want[..]);
    // Delete id 3, sequence 4: length 12, word id 3 op DEL 1.
    assert_eq!(scan::pkt_offload_del_packet(3, 4), [0x25, 0x01, 0x00, 0x04, 0x0c, 0xc0, 0, 0, 0x03, 0x01, 0, 0]);
}

fn wild_req<'a>(chs: &'a [ScanChannel]) -> Request<'a> { Request::wildcard(chs, [&[], &[], &[]], &[]) }

/// The templates `HwScan` sets up for one wildcard SSID: ids 0-2 wildcard
/// per band, 3-5 the SSID's (the 6 GHz one marked wildcard_6ghz).
fn wild_pkts() -> PktLists {
    let mut p = PktLists::new();
    p.wildcard = [0, 1, 2];
    p.list[0][0] = (3, false);
    p.list[1][0] = (4, false);
    p.list[2][0] = (5, true);
    p.len = [1, 1, 1];
    p
}

#[test]
fn channel_list_follows_linux() {
    let op = Chan::new(Band::G5, 36, Bw::B80, 42).unwrap();
    let chs = [ch(Band::G2, 1), ScanChannel { no_ir: true, ..ch(Band::G2, 12) },
        ScanChannel { no_ir: true, radar: true, ..ch(Band::G5, 52) }, ch(Band::G6, 37), ch(Band::G6, 1)];
    let li = ListInputs { connected: false, wifi_role: vif::WIFI_ROLE_STATION, op_tx_null: false, op: &op };
    let mut out = [ChInfo::default(); 16];
    let n = scan::prep_chan_list(&wild_req(&chs), &li, &wild_pkts(), &mut out).unwrap();
    assert_eq!(n, 5);
    let words = |c: &ChInfo| { let b = scan::chinfo_elem(c, false); (0..7).map(|i| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap())).collect::<Vec<_>>() };
    // 2.4 GHz 1, active: period 45, action 0x1f, 1 packet (id 3), TX,
    // pause data, probe id 0xff.
    assert_eq!(words(&out[0]), [0x0101_002d, 0x00ff_31f8, 3, 0, 0, 0, 0]);
    // 2.4 GHz 12, NO_IR: DFS type, period max(45, 105), dwell 20.
    assert_eq!(words(&out[1]), [0x0c0c_1469, 0x01ff_31f8, 3, 0, 0, 0, 0]);
    // 5 GHz 52, radar: band 1, the 5 GHz SSID template (id 4).
    assert_eq!(words(&out[2]), [0x3434_1469, 0x01ff_71f8, 4, 0, 0, 0, 0]);
    // 6 GHz 37 (PSC) with only the wildcard SSID: no TX, 30 - 10 TU, the
    // 6 GHz wildcard template is not listed.
    assert!(out[3].is_psc);
    assert_eq!(words(&out[3]), [0x2525_0014, 0x00ff_a0f8, 0, 0, 0, 0, 0]);
    // 6 GHz 1 (not PSC): the same.
    assert!(!out[4].is_psc);
    assert_eq!(words(&out[4]), [0x0101_0014, 0x00ff_a0f8, 0, 0, 0, 0, 0]);

    // A named SSID: on a PSC channel the probe goes out (30 TU, 1 packet);
    // a non-PSC channel stays passive.
    let ssids: [&[u8]; 1] = [b"home"];
    let mut req = wild_req(&chs[3..]);
    req.ssids = &ssids;
    let mut p = wild_pkts();
    p.list[2][0] = (5, false);
    let n = scan::prep_chan_list(&req, &li, &p, &mut out).unwrap();
    assert_eq!(n, 2);
    assert_eq!(words(&out[0]), [0x2525_001e, 0x00ff_b1f8, 5, 0, 0, 0, 0]);
    assert_eq!(words(&out[1]), [0x0101_0014, 0x00ff_a1f8, 5, 0, 0, 0, 0]);

    // Random sequence numbers, a mandatory duration.
    let mut req = wild_req(&chs[..1]);
    req.random_sn = true;
    req.duration = 60;
    req.duration_mandatory = true;
    scan::prep_chan_list(&req, &li, &wild_pkts(), &mut out).unwrap();
    assert_eq!(words(&out[0])[..2], [0x0101_003c, 0x04ff_31f8]);

    // Connected: the operating channel comes back before the off-channel
    // time would pass 100 TU (45 + 45 = 90, then 90 + 45 > 100), with its
    // own channel, bandwidth, band and a null frame.
    let li = ListInputs { connected: true, wifi_role: vif::WIFI_ROLE_STATION, op_tx_null: true, op: &op };
    let chs3 = [ch(Band::G2, 1), ch(Band::G2, 6), ch(Band::G2, 11), ch(Band::G2, 13)];
    let n = scan::prep_chan_list(&wild_req(&chs3), &li, &wild_pkts(), &mut out).unwrap();
    // The first channel already counts: 0 + 45 <= 100; 45 + 45 <= 100;
    // 90 + 45 > 100 -> operating channel, then 0 + 45, 45 + 45.
    assert_eq!(n, 5);
    assert_eq!(out.iter().take(n).map(|c| c.pri_ch).collect::<Vec<_>>(), [1, 6, 36, 11, 13]);
    // Operating channel: period 45, center 42, primary 36, band 5 GHz,
    // 80 MHz, null frame, no packets, no pause.
    assert_eq!(words(&out[2])[..2], [0x242a_002d, 0x02ff_50fa]);
}

#[test]
fn list_and_offload_commands() {
    let op = Chan::new(Band::G5, 36, Bw::B80, 42).unwrap();
    let c = ChInfo { period: 45, central_ch: 1, pri_ch: 1, notify_action: 0x1f, ..ChInfo::default() };
    let mut out = [0u8; 2048];
    let n = scan::scan_list_packet(&[c, c], 7, &mut out).unwrap();
    assert_eq!(n, 8 + 4 + 56);
    // MAC / FW_OFLD / ADD_SCANOFLD_CH (0x16), both acks; count 2, 7 words each.
    assert_eq!(&out[..12], &[0x25, 0x16, 0x00, 0x07, 68, 0xc0, 0, 0, 2, 7, 0, 0]);
    assert_eq!(scan::SCAN_LIST_LIMIT_AX, 69);
    assert!(scan::scan_list_packet(&[c; 70], 0, &mut out).is_none());
    let n = scan::scan_list_packet(&[c; 69], 0, &mut out).unwrap();
    assert!(n + 16 <= 2048, "a full batch fits one command buffer");

    let v = Vif::station(MAC);
    let start = scan::scan_offload_packet(&v, &ScanOption { enable: true, ..Default::default() }, &op, 9);
    // MAC / FW_OFLD / SCANOFLD (0x17), both acks, 36 bytes; operation 1,
    // notify end.
    assert_eq!(&start[..8], &[0x25, 0x17, 0x00, 0x09, 36, 0xc0, 0, 0]);
    assert_eq!(&start[8..], &le(&[0x0010_0000, 1, 0, 0, 0, 0, 0])[..]);
    let stop = scan::scan_offload_payload(&v, &ScanOption::default(), &op);
    assert_eq!(&stop[..], &le(&[0, 1, 0, 0, 0, 0, 0])[..]);
    // Connected: back to 5 GHz 36 / 80 MHz (center 42) between channels.
    let conn = scan::scan_offload_payload(&v, &ScanOption { enable: true, target_ch_mode: true, ..Default::default() }, &op);
    assert_eq!(&conn[..8], &le(&[0x0050_0000, 0x002a_2443])[..]);
    // Another MAC id and port land in their fields.
    let v2 = Vif { mac_id: 5, port: 2, ..v };
    assert_eq!(&scan::scan_offload_payload(&v2, &ScanOption { enable: true, ..Default::default() }, &op)[..4],
        &0x0012_0005u32.to_le_bytes());
}

#[test]
fn scan_events_and_offload_answers_parse() {
    // MAC / OFLD (1) / SCANOFLD_RSP (9): primary 36, reason enter (3),
    // status 0, period 45; word 5: TX fail 2, air density 3, band 5 GHz.
    let mut b = le(&[0x0905, 36, 0x2d03_0024, 0, 0, 0x0100_0032, 0, 0, 0]);
    let hdr = c2h::Header::decode(&b).unwrap();
    assert_eq!((hdr.category, hdr.class, hdr.func, hdr.len), (1, 1, 9, 36));
    let n = ScanNotify { pri_ch: 36, reason: Reason::EnterCh, status: 0, period: 45, tx_fail: 2, air_density: 3, band: 1, mac_idx: 0 };
    assert_eq!(scan::parse_ofld(&c2h::parse(&b)), Some(Ofld::Scan(n)));
    assert_eq!(scan::scan_notify_c2h(&n).to_vec(), b);
    // End of scan, success (status 1), reasons by number.
    b[10] = 5;
    b[10] |= 1 << 4;
    match scan::parse_ofld(&c2h::parse(&b)) {
        Some(Ofld::Scan(x)) => assert_eq!((x.reason, x.status), (Reason::EndScan, scan::SCAN_STATUS_SUCCESS)),
        o => panic!("{o:?}"),
    }
    assert_eq!(Reason::from_raw(8), Reason::EnterOp);
    assert_eq!(Reason::from_raw(12), Reason::Other(12));
    // A short event (only word 2): word 5 reads 0.
    let short = le(&[0x0905, 12, 0x0004_0006]);
    match scan::parse_ofld(&c2h::parse(&short)) {
        Some(Ofld::Scan(x)) => assert_eq!((x.pri_ch, x.reason, x.band), (6, Reason::LeaveCh, 0)),
        o => panic!("{o:?}"),
    }
    // MAC / OFLD / PKT_OFLD_RSP (2): id 4, op DEL, length 60.
    let p = le(&[0x0205, 12, 0x003c_0104]);
    assert_eq!(scan::parse_ofld(&c2h::parse(&p)), Some(Ofld::PktOfld(scan::PktOfldRsp { id: 4, op: 1, len: 60 })));
    assert_eq!(scan::pkt_ofld_rsp_c2h(&scan::PktOfldRsp { id: 4, op: 1, len: 60 }).to_vec(), p);
    // Not an offload event.
    assert_eq!(scan::parse_ofld(&c2h::parse(&le(&[0x0201, 12, 0]))), None);
    assert_eq!(scan::parse_ofld(&c2h::parse(&le(&[0x0905, 8]))), None);
}

#[test]
fn default_list_of_the_world_domain() {
    let mut out = [ch(Band::G2, 0); scan_chan::ALL];
    let n = scan_chan::default_channels(&scan_chan::WORLD, Policy::WORLDWIDE, &mut out);
    // 2.4 GHz 1-14; 5 GHz 36-165 (UNII-4 blocked, 6 GHz blocked).
    assert_eq!(n, 14 + 25);
    let l = &out[..n];
    assert!(l[..11].iter().all(|c| !c.no_ir && !c.radar));
    assert!(l[11..14].iter().all(|c| c.no_ir && !c.radar), "12, 13, 14 passive");
    let five: Vec<_> = l[14..].iter().map(|c| (c.ch, c.no_ir, c.radar)).collect();
    assert_eq!(five[0], (36, true, false));
    assert_eq!(five[4], (52, true, true));
    assert_eq!(five[8], (100, true, true));
    assert_eq!(five[19], (144, true, true));
    assert_eq!(five[20], (149, true, false));
    assert_eq!(five[24], (165, true, false));
    // UNII-4 allowed: still disabled by the world rules (no rule holds it).
    let n2 = scan_chan::default_channels(&scan_chan::WORLD, Policy { unii4: true, band_6ghz: true }, &mut out);
    assert_eq!(n2, n);
    // A caller's rules that hold 6 GHz: every 6 GHz channel, then split as
    // cfg80211 does for rtw89 (2.4/5 GHz first).
    let rules = [RegRule { start_khz: 2_400_000, end_khz: 2_500_000, no_ir: false, dfs: false },
        RegRule { start_khz: 5_925_000, end_khz: 7_125_000, no_ir: true, dfs: false }];
    let n3 = scan_chan::default_channels(&rules, Policy { unii4: true, band_6ghz: true }, &mut out);
    assert_eq!(n3, 14 + 59);
    let (mut a, mut b) = ([ch(Band::G2, 0); scan_chan::ALL], [ch(Band::G2, 0); scan_chan::ALL]);
    let (first, second) = scan_chan::split_6ghz(&out[..n3], &mut a, &mut b);
    assert_eq!((first.len(), second.len()), (14, 59));
    assert_eq!(second.iter().filter(|c| scan::is_psc(c.band, c.ch)).count(), 15);
    assert_eq!(second[1].ch, 5);
}

#[test]
fn ppdu_status_gives_the_signal() {
    let d = RxDesc { ppdu_cnt: 3, data_rate: 0x4, bw: 0, gi_ltf: 0, ..RxDesc::default() };
    // PHY status only: valid, length 1 (8 bytes), RSSI A 0x50, B 0x60.
    let phy = le(&[1 << 7 | 1 << 8 | 0x58 << 24, 0x6050]);
    let p = ppdu::parse(&d, &phy);
    assert!(p.valid);
    assert_eq!((p.rssi_avg, p.rssi), (0x58, [0x50, 0x60]));
    let sig = ppdu::Signal::of(&p);
    // (0x60 >> 1) - 110 = -62; path A (0x50 >> 1) - 110 = -70.
    assert_eq!((sig.signal, sig.chain), (-62, [-70, -62]));
    // Length mismatch or not valid: nothing parsed, RSSI 0 (-110 dBm).
    assert!(!ppdu::parse(&d, &le(&[1 << 7 | 2 << 8, 0x6050])).valid);
    assert_eq!(ppdu::Signal::of(&ppdu::parse(&d, &le(&[1 << 8, 0x6050]))).signal, -110);
    // With MAC info: one user (padded to 8), no counters, PLCP 1 unit.
    let dm = RxDesc { mac_info_valid: true, ..d };
    let mut b = le(&[1, 1 << 16, 1 | 1 << 4, 0]);
    b.extend([0u8; 8]);
    b.extend(&phy);
    let p = ppdu::parse(&dm, &b);
    assert!(p.valid && p.has_bcn && !p.has_data);
    assert_eq!(p.rssi, [0x50, 0x60]);
    // Too many users.
    assert!(!ppdu::parse(&dm, &le(&[9, 0, 0, 0])).valid);
    // Matching: counter, rate index, guard interval, bandwidth.
    assert!(ppdu::matches(3, &d, &d));
    assert!(!ppdu::matches(2, &d, &d));
    assert!(!ppdu::matches(3, &d, &RxDesc { data_rate: 0x5, ..d }));
    assert!(!ppdu::matches(3, &d, &RxDesc { bw: 1, ..d }));
    // HT MCS 7 vs HT MCS 7 at another NSS index bit: same index 7.
    assert_eq!(ppdu::rate_idx(0x80 | 7), 7);
    // An unknown GI never matches a report.
    assert!(!ppdu::matches(3, &RxDesc { gi_ltf: 7, ..d }, &RxDesc { gi_ltf: 7, ..d }));
    assert!(ppdu::waits_for_report(&RxDesc { long_rxdesc: true, frame_type: 0, ..d }));
    assert!(!ppdu::waits_for_report(&RxDesc { long_rxdesc: true, frame_type: 1, ..d }));
    assert!(!ppdu::waits_for_report(&d));
}

// ---- whole scans on the simulated chip ----

const REGION: u64 = 8 << 20;
const CFG: Config = Config { ltr_enabled: true, fw_log: false };
const DM_INPUTS: dm::Inputs = dm::Inputs { xtal_cap: 0x3a, thermal_trim: Some([0x1b, 0x06]), pa_bias_trim: Some([0xa5, 0x3c]),
    rx: dm::RxConfig::CHIP_DEFAULT };

fn image_bytes() -> Vec<u8> {
    let mut v = vec![0u8; 32];
    v[4..8].copy_from_slice(&[0, 27, 138, 1]);
    v[24..28].copy_from_slice(&(1u32 << 8).to_le_bytes());
    v.extend_from_slice(&0x0010_0000u32.to_le_bytes());
    v.extend_from_slice(&(4000u32 | 1 << 24).to_le_bytes());
    v.extend_from_slice(&[0; 8]);
    v.extend((0..4000).map(|b| (b * 7) as u8));
    v
}

struct Rig {
    chip: SimChip,
    mem: Memory,
    start: Start<'static>,
    store: Box<Store>,
    now: u64,
    state: Option<ChannelState>,
}

fn blank_efuse() -> efuse::Efuse {
    efuse::Efuse { autoload_ok: true, info: efuse::parse_logical(&[0xff; efuse::LOGICAL_SIZE]),
        phycap: efuse::parse_phycap(&[0xff; efuse::PHYCAP_SIZE]) }
}

fn inputs(rig: &Rig) -> Inputs {
    let d = &rig.start.dm().state;
    Inputs::new(&blank_efuse(), d.rpl_offset_base[0], 0, 1, [d.avg_thermal[0].read(), d.avg_thermal[1].read()], &txpwr::Rfe::builtin())
}

fn set_channel(rig: &mut Rig, ch: Chan) -> SetChannel {
    let mut sc = SetChannel::new(ch, inputs(rig), &rig.store.gain, rig.state.expect("started"), false, &txpwr::Rfe::builtin());
    let mut buf = vec![0u8; pcie::RX_BUF_BYTES as usize];
    for _ in 0..2_000_000 {
        let step = sc.advance(&mut rig.chip, &mut rig.mem, rig.start.link(), rig.now).unwrap();
        while rig.start.poll_rx(&mut rig.chip, &mut rig.mem, &mut buf, 64, |_| {}) > 0 {}
        match step {
            channel::Step::More { wait_us } => rig.now += wait_us as u64,
            channel::Step::Done => { rig.state = Some(*sc.state()); return sc; }
        }
    }
    panic!("switch never ended");
}

/// Booted, started, the station interface added, on 2.4 GHz channel 6.
fn rig() -> Rig {
    let raw = image_bytes();
    let img = Image::parse(&raw, None).unwrap();
    let mut chip = SimChip::new();
    chip.regs.insert(r::SYS_CFG1, 1 << 12);
    chip.rfk_ready();
    chip.fw_acks = true;
    let layout = Layout::standard(REGION).unwrap();
    let mut mem = Memory::new(REGION as usize);
    chip.attach(mem.clone());
    pcie::post_rx_buffers(&mut mem, &layout, BUS_BASE);
    let mut b = Boot::new(&img, 2020, layout, BUS_BASE, 1);
    let mut now = 0u64;
    loop {
        match b.advance(&mut chip, &mut mem, now).unwrap() {
            Progress::Done => break,
            Progress::More { wait_us } => now += wait_us.max(1) as u64,
        }
    }
    let ch = b.channel().expect("boot finished");
    let start = Start::with_channel(ch, 1, DM_INPUTS, Tables::builtin_8852c(), 1, CFG);
    let mut rig = Rig { chip, mem, start, store: Box::new(Store::new()), now, state: None };
    let mut buf = vec![0u8; pcie::RX_BUF_BYTES as usize];
    loop {
        let step = rig.start.advance(&mut rig.chip, &mut rig.mem, &mut rig.store, rig.now).unwrap();
        while rig.start.poll_rx(&mut rig.chip, &mut rig.mem, &mut buf, 64, |_| {}) > 0 {}
        match step {
            start::Step::More { wait_us } => rig.now += wait_us.max(1) as u64,
            start::Step::Done => break,
        }
    }
    rig.state = Some(ChannelState::new(rig.start.dm().rfk().state));
    let mut add = AddInterface::new(Vif::station(MAC), false).unwrap();
    loop {
        let step = add.advance(&mut rig.chip, &mut rig.mem, rig.start.link(), rig.now).unwrap();
        while rig.start.poll_rx(&mut rig.chip, &mut rig.mem, &mut buf, 64, |_| {}) > 0 {}
        match step {
            Progress::More { wait_us } => rig.now += wait_us.max(1) as u64,
            Progress::Done => break,
        }
    }
    set_channel(&mut rig, op_chan());
    rig
}

fn op_chan() -> Chan { Chan::new(Band::G2, 6, Bw::B20, 6).unwrap() }

#[derive(Debug, Default)]
struct Seen {
    frames: Vec<(Band, u8, u32, Option<i8>, bool, Vec<u8>)>,
    notes: Vec<ScanNotify>,
    restored: Vec<(Chan, Band)>,
    outcome: Option<Outcome>,
    steps: u32,
}

/// Drives a scan to its end; `abort_after` steps into the run, asks for an
/// abort. Runs the restoring channel switch when asked.
fn run(rig: &mut Rig, sc: &mut HwScan<'_>, abort_after: Option<u32>) -> Seen {
    let mut seen = Seen::default();
    let mut buf = vec![0u8; pcie::RX_BUF_BYTES as usize];
    for i in 0..100_000u32 {
        if Some(i) == abort_after { sc.abort(); }
        let step = sc.advance(&mut rig.chip, &mut rig.mem, rig.start.link(), &mut buf, rig.now, |o| match o {
            Out::Frame(f) => seen.frames.push((f.band, f.channel, f.freq, f.signal.map(|x| x.signal), f.is_bss(), f.bytes.to_vec())),
            Out::Notify(n) => seen.notes.push(n),
            Out::C2h(_) => {}
        }).unwrap();
        seen.steps += 1;
        match step {
            Step::More { wait_us } => rig.now += wait_us as u64,
            Step::SetChannel(ch) => {
                let last = sc.band_before_restore();
                seen.restored.push((ch, last));
                rig.state.as_mut().unwrap().band = Some(last);
                set_channel(rig, ch);
                sc.channel_restored();
            }
            Step::Done(o) => { seen.outcome = Some(o); return seen; }
        }
    }
    panic!("scan never ended");
}

fn beacon(bssid: u8) -> Vec<u8> {
    // Beacon (subtype 8), from 02:00:00:00:00:<bssid>, then a fake FCS.
    let mut f = vec![0x80, 0x00, 0, 0];
    f.extend([0xff; 6]);
    f.extend([2, 0, 0, 0, 0, bssid]);
    f.extend([2, 0, 0, 0, 0, bssid]);
    f.extend([0, 0]);
    f.extend([0; 12]);
    f.extend([0, 3, b'n', b'e', b't']);
    f.extend([0xde, 0xad, 0xbe, 0xef]);
    f
}

/// (H2C class, function) of the commands sent from index `from` on.
fn cmds(chip: &SimChip, from: usize) -> Vec<(u8, u8)> {
    chip.fwcmds[from..].iter().filter(|(w0, _)| w0 >> 24 == 13)
        .map(|(_, p)| { let w = u32::from_le_bytes(p[..4].try_into().unwrap()); (((w >> 2) & 0x3f) as u8, (w >> 8) as u8) })
        .collect()
}

#[test]
fn full_scan_with_6ghz_psc_surfaces_beacons_and_restores() {
    let mut rig = rig();
    let edcca_before = rig.chip.reg(BB + s::R_SEG0R_EDCCA_LVL);
    rig.chip.regs.insert(BB + s::R_SEG0R_EDCCA_LVL, 0x1122_3344);
    rig.chip.regs.insert(s::R_AX_INT_MIT_RX_V1, 0x55);
    let _ = edcca_before;
    rig.chip.scan.autorun = true;
    rig.chip.scan.air = vec![
        AirFrame { band: 0, ch: 1, frame: beacon(1), rssi: Some((0x50, 0x60)), ppdu_cnt: 1, data_rate: 0 },
        AirFrame { band: 1, ch: 36, frame: beacon(2), rssi: Some((0x40, 0x30)), ppdu_cnt: 2, data_rate: 4 },
        AirFrame { band: 2, ch: 37, frame: beacon(3), rssi: None, ppdu_cnt: 3, data_rate: 4 },
        AirFrame { band: 2, ch: 37, frame: beacon(4), rssi: Some((0x20, 0x22)), ppdu_cnt: 4, data_rate: 4 },
    ];
    let chs = [ch(Band::G2, 1), ch(Band::G5, 36), ch(Band::G6, 37), ch(Band::G6, 1)];
    let band_ies: [&[u8]; 3] = [&[1, 4, 0x02, 0x04, 0x0b, 0x16], &[1, 1, 0x8c], &[1, 1, 0x8c]];
    let req = Request::wildcard(&chs, band_ies, &[0xff, 1, 0x23]);
    let cmd0 = rig.chip.fwcmds.len();
    let writes0 = rig.chip.writes.len();
    let mut sc = HwScan::new(Vif::station(MAC), op_chan(), req, ChipState::initial(DEFAULT_AX_RX_FLTR)).unwrap();
    let seen = run(&mut rig, &mut sc, None);
    assert_eq!(seen.outcome, Some(Outcome::Completed));

    // Order of the host commands: six template adds, the address CAM with
    // the scan address, the list, the start; after the restoring switch,
    // the address CAM again and the six deletes.
    let po = (0x9, 0x1);
    let mut want = vec![po; 6];
    want.extend([(0x6, 0x0), (0x9, 0x16), (0x9, 0x17)]);
    let got = cmds(&rig.chip, cmd0);
    assert_eq!(&got[..9], &want[..]);
    let tail = &got[got.len() - 7..];
    assert_eq!(tail[0], (0x6, 0x0));
    assert_eq!(&tail[1..], &[po; 6]);
    assert_eq!(sc.report.templates, 6);
    assert_eq!(sc.report.batches, 1);
    assert!(rig.chip.scan.templates.is_empty(), "every template deleted");
    assert_eq!(sc.chip.pkt_offload, [0; 8], "every id released");

    // The templates: wildcard per band, then the (empty) SSID per band, in
    // ids 0..5, each the probe request with that band's IEs and the common ones.
    let adds: Vec<_> = rig.chip.scan.pkt_cmds.iter().filter(|c| c.1 == 0).collect();
    assert_eq!(adds.iter().map(|c| c.0).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5]);
    let mut t = [0u8; 128];
    let n = scan::probe_req(&MAC, b"", &[band_ies[0], &[0xff, 1, 0x23]], &mut t).unwrap();
    assert_eq!(adds[0].3, &t[..n]);
    assert_eq!(adds[0].2 as usize, n);
    assert_eq!(adds[3].3, &t[..n]);
    let dels: Vec<_> = rig.chip.scan.pkt_cmds.iter().filter(|c| c.1 == 1).map(|c| c.0).collect();
    assert_eq!(dels, [0, 3, 1, 4, 2, 5]);

    // The list: four channels; 2.4 GHz 1 and 5 GHz 36 active with their
    // SSID template, 6 GHz 37 (PSC) and 1 passive at 20 TU (wildcard only).
    let list = &rig.chip.scan.lists[0];
    assert_eq!(&list[..4], &[4, 7, 0, 0]);
    let w = |i: usize, k: usize| u32::from_le_bytes(list[4 + i * 28 + k * 4..][..4].try_into().unwrap());
    assert_eq!((w(0, 0), w(0, 1), w(0, 2)), (0x0101_002d, 0x00ff_31f8, 3));
    assert_eq!((w(1, 0), w(1, 1), w(1, 2)), (0x2424_002d, 0x00ff_71f8, 4));
    assert_eq!((w(2, 0), w(2, 1), w(2, 2)), (0x2525_0014, 0x00ff_a0f8, 0));
    assert_eq!((w(3, 0), w(3, 1)), (0x0101_0014, 0x00ff_a0f8));
    assert_eq!(rig.chip.scan.starts, [le(&[0x0010_0000, 1, 0, 0, 0, 0, 0])]);

    // Events: enter / leave per channel, then the end.
    assert_eq!(seen.notes.iter().filter(|n| n.reason == Reason::EnterCh).count(), 4);
    assert_eq!(seen.notes.last().unwrap().reason, Reason::EndScan);
    assert_eq!(sc.report.channels_entered, 4);

    // Frames: each on the channel the firmware was on, with the signal of
    // its report; the 6 GHz beacon without a report goes up without one
    // when the next PPDU starts.
    let f: Vec<_> = seen.frames.iter().map(|x| (x.0, x.1, x.2, x.3, x.4)).collect();
    assert_eq!(f, [
        (Band::G2, 1, 2412, Some(-62), true),
        (Band::G5, 36, 5180, Some(-78), true),
        (Band::G6, 37, 6135, None, true),
        (Band::G6, 37, 6135, Some(-93), true),
    ]);
    assert_eq!(seen.frames[0].5, beacon(1));

    // The operating channel set again, its band compared with the last
    // channel scanned (6 GHz).
    assert_eq!(seen.restored, [(op_chan(), Band::G6)]);

    // The chip state: during the scan, the RX filter without beacon check,
    // broadcast and A1 match, then the default again; port RX sync off
    // then on; EDCCA at 249 then back; interrupt mitigation 0; DIG paused
    // (PD lower bound 0, spatial reuse off) and resumed with bak_dig 0.
    let ws = &rig.chip.writes[writes0..];
    let fltr: Vec<u32> = ws.iter().filter(|x| x.0 == s::R_AX_RX_FLTR_OPT).map(|x| x.1 & s::B_AX_RX_FLTR_CFG_MASK).collect();
    assert_eq!(fltr, [DEFAULT_AX_RX_FLTR & !0x86, DEFAULT_AX_RX_FLTR]);
    let port: Vec<u32> = ws.iter().filter(|x| x.0 == h::R_AX_PORT_CFG_P0).map(|x| x.1 & h::B_AX_TSF_UDT_EN).collect();
    assert_eq!(port, [0, h::B_AX_TSF_UDT_EN]);
    let edcca: Vec<u32> = ws.iter().filter(|x| x.0 == BB + s::R_SEG0R_EDCCA_LVL).map(|x| x.1).collect();
    assert_eq!(edcca[2], 0xf922_f9f9);
    assert_eq!(*edcca.last().unwrap(), 0x1122_3344);
    assert_eq!(rig.chip.reg(s::R_AX_INT_MIT_RX_V1), 0);
    assert!(ws.iter().any(|x| x.0 == s::R_AX_INT_MIT_RX_V1 && x.1 == 0));
    let pd: Vec<u32> = ws.iter().filter(|x| x.0 == BB + s::R_SEG0R_PD).map(|x| x.1).collect();
    assert_eq!(pd.len(), 4, "suspend and resume, two fields each");
    assert_eq!(rig.chip.reg(BB + s::R_SEG0R_PD) & (s::B_SEG0R_PD_LOWER_BOUND_MSK | s::B_SEG0R_PD_SPATIAL_REUSE_EN_MSK), 0);
    assert!(!sc.chip.dig_paused);

    // The address CAM went out with the scan address (here the interface's).
    let cam: Vec<_> = rig.chip.fwcmds[cmd0..].iter().filter(|(w0, p)| w0 >> 24 == 13 && p[1] == 0 && (p[0] >> 2) == 6).collect();
    assert_eq!(cam.len(), 2);
    assert_eq!(&cam[0].1[8..], &vif::addr_cam_payload(&Vif::station(MAC))[..]);
}

#[test]
fn random_address_goes_into_templates_and_cam() {
    let mut rig = rig();
    rig.chip.scan.autorun = true;
    let chs = [ch(Band::G2, 1)];
    let ssids: [&[u8]; 2] = [b"", b"home"];
    let mut req = Request::wildcard(&chs, [&[], &[], &[]], &[]);
    req.ssids = &ssids;
    let rnd = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    req.mac_addr = Some(rnd);
    let cmd0 = rig.chip.fwcmds.len();
    let mut sc = HwScan::new(Vif::station(MAC), op_chan(), req, ChipState::initial(DEFAULT_AX_RX_FLTR)).unwrap();
    let seen = run(&mut rig, &mut sc, None);
    assert_eq!(seen.outcome, Some(Outcome::Completed));
    // 3 wildcard + 2 SSIDs x 3 bands.
    assert_eq!(sc.report.templates, 9);
    let adds: Vec<_> = rig.chip.scan.pkt_cmds.iter().filter(|c| c.1 == 0).collect();
    assert!(adds.iter().all(|c| c.3[10..16] == rnd));
    assert_eq!(&adds[6].3[24..30], &[0, 4, b'h', b'o', b'm', b'e']);
    // Both SSID templates of 2.4 GHz listed on the channel (ids 3 and 6).
    let list = &rig.chip.scan.lists[0];
    assert_eq!(u32::from_le_bytes(list[4 + 4..][..4].try_into().unwrap()) >> 8 & 0xf, 2);
    assert_eq!(u32::from_le_bytes(list[4 + 8..][..4].try_into().unwrap()), 3 | 6 << 8);
    let cam: Vec<_> = rig.chip.fwcmds[cmd0..].iter().filter(|(w0, p)| w0 >> 24 == 13 && p[1] == 0 && (p[0] >> 2) == 6).collect();
    let mut v = Vif::station(MAC);
    v.mac_addr = rnd;
    assert_eq!(&cam[0].1[8..], &vif::addr_cam_payload(&v)[..]);
    assert_eq!(&cam[1].1[8..], &vif::addr_cam_payload(&Vif::station(MAC))[..]);
}

#[test]
fn abort_stops_the_firmware_and_restores() {
    let mut rig = rig();
    rig.chip.scan.autorun = false;
    let chs = [ch(Band::G2, 1), ch(Band::G2, 6)];
    let cmd0 = rig.chip.fwcmds.len();
    let mut sc = HwScan::new(Vif::station(MAC), op_chan(), wild_req(&chs), ChipState::initial(DEFAULT_AX_RX_FLTR)).unwrap();
    // Let it start; the firmware is silent, so it stays running.
    let seen = run(&mut rig, &mut sc, Some(40));
    assert_eq!(seen.outcome, Some(Outcome::Aborted));
    assert_eq!(rig.chip.scan.starts.len(), 2);
    assert_eq!(rig.chip.scan.starts[1], le(&[0, 1, 0, 0, 0, 0, 0]), "stop: operation 0");
    assert_eq!(seen.restored.len(), 1);
    assert_eq!(seen.restored[0].1, Band::G2, "nothing entered: the operating band");
    let got = cmds(&rig.chip, cmd0);
    assert_eq!(got.iter().filter(|c| **c == (0x9, 0x17)).count(), 2);
    assert!(rig.chip.scan.templates.is_empty());
    assert_eq!(rig.chip.reg(s::R_AX_RX_FLTR_OPT) & s::B_AX_RX_FLTR_CFG_MASK, DEFAULT_AX_RX_FLTR);
    assert_eq!(sc.report.cmd_failures, 0);

    // A firmware that never answers the stop: 100 ms, named, then the same
    // completion.
    let mut rig = rig_again();
    rig.chip.scan.stop_silent = true;
    let mut sc = HwScan::new(Vif::station(MAC), op_chan(), wild_req(&chs), ChipState::initial(DEFAULT_AX_RX_FLTR)).unwrap();
    let t0 = rig.now;
    let seen = run(&mut rig, &mut sc, Some(40));
    assert_eq!(seen.outcome, Some(Outcome::Aborted));
    assert_eq!(sc.report.last_failure, Some(("scan offload stop", scan::CmdFail::Timeout)));
    assert!(rig.now - t0 >= 100_000);
}

fn rig_again() -> Rig { rig() }

#[test]
fn rejected_list_aborts_and_refused_templates_retry_then_fail() {
    // The list command's done ack carries an error: abort (stop, end of
    // scan), then the completion.
    let mut rig = rig();
    rig.chip.scan.autorun = true;
    rig.chip.h2c_reject.insert((0x9, 0x16), 0x41);
    let chs = [ch(Band::G2, 1)];
    let mut sc = HwScan::new(Vif::station(MAC), op_chan(), wild_req(&chs), ChipState::initial(DEFAULT_AX_RX_FLTR)).unwrap();
    let seen = run(&mut rig, &mut sc, None);
    assert_eq!(seen.outcome, Some(Outcome::Aborted));
    assert_eq!(sc.report.last_failure, Some(("add scan channels", scan::CmdFail::Rejected)));
    assert_eq!(rig.chip.scan.starts, [le(&[0, 1, 0, 0, 0, 0, 0])], "only the stop went out");
    // Only bits 5:0 of the return code count for the list command.
    let mut rig = rig_again();
    rig.chip.scan.autorun = true;
    rig.chip.h2c_reject.insert((0x9, 0x16), 0x40);
    let mut sc = HwScan::new(Vif::station(MAC), op_chan(), wild_req(&chs), ChipState::initial(DEFAULT_AX_RX_FLTR)).unwrap();
    assert_eq!(run(&mut rig, &mut sc, None).outcome, Some(Outcome::Completed));

    // One refused template: deleted, tried again with the same id.
    let mut rig = rig_again();
    rig.chip.scan.autorun = true;
    rig.chip.scan.refuse_adds = 1;
    let mut sc = HwScan::new(Vif::station(MAC), op_chan(), wild_req(&chs), ChipState::initial(DEFAULT_AX_RX_FLTR)).unwrap();
    assert_eq!(run(&mut rig, &mut sc, None).outcome, Some(Outcome::Completed));
    assert_eq!(sc.report.template_retries, 1);
    let ops: Vec<_> = rig.chip.scan.pkt_cmds.iter().take(3).map(|c| (c.0, c.1)).collect();
    assert_eq!(ops, [(0, 0), (0, 1), (0, 0)]);

    // Refused twice: the scan fails before touching the chip; what was
    // added is deleted; no restore.
    let mut rig = rig_again();
    rig.chip.scan.refuse_adds = 2;
    let w0 = rig.chip.writes.len();
    let mut sc = HwScan::new(Vif::station(MAC), op_chan(), wild_req(&chs), ChipState::initial(DEFAULT_AX_RX_FLTR)).unwrap();
    let seen = run(&mut rig, &mut sc, None);
    assert_eq!(seen.outcome, Some(Outcome::Failed));
    assert!(seen.restored.is_empty());
    assert!(rig.chip.scan.lists.is_empty());
    assert!(!rig.chip.writes[w0..].iter().any(|x| x.0 == s::R_AX_RX_FLTR_OPT || x.0 == h::R_AX_PORT_CFG_P0));
    assert_eq!(sc.chip.pkt_offload, [0; 8]);

    // A firmware that never answers templates: 100 ms each, then the same.
    let mut rig = rig_again();
    rig.chip.scan.pkt_silent = true;
    let mut sc = HwScan::new(Vif::station(MAC), op_chan(), wild_req(&chs), ChipState::initial(DEFAULT_AX_RX_FLTR)).unwrap();
    let seen = run(&mut rig, &mut sc, None);
    assert_eq!(seen.outcome, Some(Outcome::Failed));
    assert_eq!(sc.report.last_failure.map(|x| x.1), Some(scan::CmdFail::Timeout));
}

#[test]
fn long_lists_go_in_batches_and_connected_scans_return_to_the_operating_channel() {
    let mut rig = rig();
    rig.chip.scan.autorun = true;
    let rules = [RegRule { start_khz: 2_400_000, end_khz: 7_200_000, no_ir: false, dfs: false }];
    let mut all = [ch(Band::G2, 0); scan_chan::ALL];
    let n = scan_chan::default_channels(&rules, Policy { unii4: true, band_6ghz: true }, &mut all);
    assert_eq!(n, 101);
    let mut sc = HwScan::new(Vif::station(MAC), op_chan(), wild_req(&all[..n]), ChipState::initial(DEFAULT_AX_RX_FLTR)).unwrap();
    let seen = run(&mut rig, &mut sc, None);
    assert_eq!(seen.outcome, Some(Outcome::Completed));
    assert_eq!(rig.chip.scan.lists.iter().map(|l| l[0]).collect::<Vec<_>>(), [69, 32]);
    assert_eq!(rig.chip.scan.starts.len(), 2);
    assert_eq!(sc.report.channels_entered, 101);
    assert_eq!(seen.restored.len(), 1);
    assert_eq!(seen.restored[0].1, Band::G6);

    // Connected (the interface has a BSSID): the start asks to come back
    // to the operating channel, and the list carries it every 100 TU.
    let mut rig = rig_again();
    rig.chip.scan.autorun = true;
    let mut v = Vif::station(MAC);
    v.bssid = [2, 0, 0, 0, 0, 9];
    let chs = [ch(Band::G2, 1), ch(Band::G2, 11), ch(Band::G5, 36)];
    let mut sc = HwScan::new(v, op_chan(), wild_req(&chs), ChipState::initial(DEFAULT_AX_RX_FLTR)).unwrap();
    let seen = run(&mut rig, &mut sc, None);
    assert_eq!(seen.outcome, Some(Outcome::Completed));
    assert_eq!(rig.chip.scan.starts[0][..8], le(&[0x0010_0000, 0x0006_0603])[..]);
    assert_eq!(sc.list().iter().map(|c| (c.pri_ch, c.tx_null)).collect::<Vec<_>>(),
        [(1, false), (11, false), (6, true), (36, false)]);
    // The firmware entered the operating channel too: frames there are
    // tagged with it.
    assert_eq!(sc.report.channels_entered, 4);
}

#[test]
fn tssi_offsets_are_kept_and_written_back() {
    let mut rig = rig();
    rig.chip.scan.autorun = true;
    rig.chip.regs.insert(BB + s::R_TXAGC_BB, 0x1234_0000);
    rig.chip.regs.insert(BB + s::R_TXAGC_BB_S1, 0xc000_0000);
    let chs = [ch(Band::G2, 1)];
    let mut chip = ChipState::initial(DEFAULT_AX_RX_FLTR);
    chip.tssi_mode = [true, true];
    chip.default_txagc_offset = [0, 0x77];
    let mut sc = HwScan::new(Vif::station(MAC), op_chan(), wild_req(&chs), chip).unwrap();
    // Keep the TSSI offsets the switch writes out of the way: compare only
    // what the scan writes after the restore.
    let seen = run(&mut rig, &mut sc, None);
    assert_eq!(seen.outcome, Some(Outcome::Completed));
    // Path A: offset field 0x1234 is neither 0xc000 nor 0, so bits 31:24
    // (0x12) are kept; path B reads 0xc000 and keeps its old value.
    assert_eq!(sc.chip.default_txagc_offset, [0x12, 0x77]);
    assert_eq!(rig.chip.reg(BB + s::R_P0_TSSI_TRK) & 0xff, 0x12);
    assert_eq!(rig.chip.reg(BB + s::R_P1_TSSI_TRK) & 0xff, 0x77);
    assert_ne!(rig.chip.reg(BB + s::R_P0_TSSI_TRK) & s::B_P0_TSSI_OFT_EN, 0);
    assert_ne!(rig.chip.reg(BB + s::R_P1_TSSI_TRK) & s::B_P1_TSSI_OFT_EN, 0);
}

#[test]
fn requests_the_firmware_cannot_take_are_refused() {
    let chs = [ch(Band::G2, 1)];
    let ssids: [&[u8]; 9] = [b""; 9];
    let mut req = wild_req(&chs);
    req.ssids = &ssids;
    assert_eq!(HwScan::new(Vif::station(MAC), op_chan(), req, ChipState::initial(0)).err(), Some(scan::Error::Request));
    let long = [0u8; 33];
    let ssids: [&[u8]; 1] = [&long];
    req.ssids = &ssids;
    assert_eq!(HwScan::new(Vif::station(MAC), op_chan(), req, ChipState::initial(0)).err(), Some(scan::Error::Request));
    let v = Vif { port: 1, ..Vif::station(MAC) };
    assert_eq!(HwScan::new(v, op_chan(), wild_req(&chs), ChipState::initial(0)).err(), Some(scan::Error::Unsupported));
}
