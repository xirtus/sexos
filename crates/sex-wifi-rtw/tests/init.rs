// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The MAC init after firmware ready (`init`) on the simulated chip: it runs
//! to completion (straight away, and after a full firmware boot), leaves the
//! registers at the values Linux rtw89 programs for the RTL8852CE over PCIe in
//! the normal quota mode, keeps Linux's order, and a chip that does not
//! answer names the part and step it stuck on.
mod sim;
use sex_wifi_rtw::boot::Boot;
use sex_wifi_rtw::fw::Image;
use sex_wifi_rtw::init::{self, Error, Init};
use sex_wifi_rtw::init_regs as i;
use sex_wifi_rtw::pcie::{self, Layout};
use sex_wifi_rtw::regs as r;
use sex_wifi_rtw::seq::{Failure, Progress};
use sim::{Memory, SimChip, BUS_BASE};

fn run_on(chip: &mut SimChip) -> (Result<(), Error>, Init, u64) {
    let mut init = Init::new();
    let mut now = 0u64;
    let mut calls = 0;
    let res = loop {
        calls += 1;
        assert!(calls < 100_000, "init never finished at {:?}", init.current());
        match init.advance(chip, now) {
            Ok(Progress::Done) => break Ok(()),
            Ok(Progress::More { wait_us }) => now += wait_us.max(1) as u64,
            Err(e) => break Err(e),
        }
    };
    (res, init, now)
}

fn run(setup: impl FnOnce(&mut SimChip)) -> (Result<(), Error>, SimChip, Init) {
    let mut chip = SimChip::new();
    setup(&mut chip);
    let (res, init, _) = run_on(&mut chip);
    (res, chip, init)
}

/// Linux ple_qt46 (min) / ple_qt47 (max), quotas 0..11.
const PLE_MIN: [u32; 12] = [525, 0, 16, 20, 13, 13, 178, 0, 32, 62, 8, 16];
const PLE_MAX: [u32; 12] = [525, 0, 32, 20, 1034, 13, 1199, 0, 1053, 62, 160, 1037];

fn check_linux_values(c: &SimChip) {
    // sys_init (8852C DMAC set, including H_AXIDMA) plus DLE back on.
    assert_eq!(c.reg(r::DMAC_FUNC_EN), 0xfb7d_4000 | r::DLE_WDE_EN | r::DLE_PLE_EN);
    assert_eq!(c.reg(r::DMAC_CLK_EN), 0x0b1f_0000 | r::DLE_WDE_CLK_EN | r::DLE_PLE_CLK_EN);
    assert_eq!(c.reg(r::CMAC_FUNC_EN) & 0xf000_003f, 0xf000_003f);
    assert_eq!(c.reg(i::CK_EN) & 0x4000_003f, 0x4000_003f);
    // BB/RF enable.
    assert_eq!((c.reg(0) >> 16) & 0x3, 0x3, "SYS_FUNC_EN BBRSTB | BB_GLB_RSTN");
    assert_ne!(c.reg(i::WLRF_CTRL) & i::AFC_AFEDIG, 0);
    assert_eq!(c.reg(i::AFE_OFF_CTRL1) & (0x3 << 21 | 0x3 << 24), 1 << 21 | 1 << 24);
    assert_eq!([c.xtal[0x00], c.xtal[0x90], c.xtal[0x80], c.xtal[0x81], c.xtal[0x03]], [0x07, 0x6c, 0xc7, 0xc7, 0x0d]);
    // DLE, normal (SCC) mode: WDE 3328 x 64 B, PLE 1904 + 16 x 128 B starting at 26 x 8 KiB.
    assert_eq!(c.reg(r::WDE_PKTBUF_CFG) & r::PKTBUF_CFG_MASK, 3328 << 16);
    assert_eq!(c.reg(r::PLE_PKTBUF_CFG) & r::PKTBUF_CFG_MASK, 1904 << 16 | 26 << 8 | 1);
    assert_eq!(c.reg(0x8c40), 3228 | 3228 << 16, "WDE HIF quota");
    assert_eq!(c.reg(0x8c44), 60 | 60 << 16, "WDE WCPU quota");
    assert_eq!(c.reg(0x8c4c), 0, "WDE packet-in quota");
    assert_eq!(c.reg(0x8c50), 40 | 40 << 16, "WDE CPU IO quota");
    for n in 0..12 {
        assert_eq!(c.reg(0x9040 + 4 * n as u32), PLE_MIN[n] | PLE_MAX[n] << 16, "PLE quota {n}");
    }
    // Preload: 10 x 52 bytes, enabled, next window 1, minimum reserve 52.
    assert_eq!(c.reg(0x9f48), 520 << 16 | 1 << 31);
    assert_eq!(c.reg(0x9f4c), 1 << 8 | 52);
    // Host flow control, rtw8852c_hfc_param_ini_pcie[SCC].
    for ch in 0..12u32 {
        let grp = if matches!(ch, 4..=7 | 10 | 11) { 1 << 31 } else { 0 };
        assert_eq!(c.reg(0x1710 + 4 * ch), 13 | 1614 << 16 | grp, "channel {ch} pages");
    }
    assert_eq!(c.reg(0x1790), 1614 | 1614 << 16);
    assert_eq!(c.reg(0x1794), 3228);
    assert_eq!(c.reg(0x17a0), 0);
    assert_eq!(c.reg(0x17a4), 0);
    assert_eq!(c.reg(r::CH_PAGE_CTRL), 2 | 40 << 16);
    assert_eq!(c.reg(r::HCI_FC_CTRL), r::HCI_FC_EN | r::HCI_FC_CH12_EN | 1 << 4, "POH, WD full cond 1, H2C full cond 0");
    // DMAC blocks.
    assert_eq!(c.reg(0x9e50) & 0x3f00, 0x0a << 8, "SS2F path to WLCPU");
    assert_eq!(c.reg(0x9c04), 0x02a9_5a95);
    assert_eq!(c.reg(0x9c14), 0x0000_aa55);
    assert_eq!(c.reg(0x9c40), 0x010e_05f0);
    assert_eq!(c.reg(0x9c00) & 0x3, 0x3);
    assert_eq!(c.reg(0x9d00) & 0x71f, 0x71f);
    assert_eq!(c.reg(0x9d1c) >> 30, 2);
    // CMAC0.
    assert_eq!(c.reg(0xc33c) & 0x7f, 0x41);
    assert_eq!(c.reg(0xce34) & 0x00ff_0101, 0x7f << 16 | 1, "address CAM range 0x7f, enabled, clear done");
    assert_eq!(c.reg(0xce28), 0x5555_5555);
    assert_eq!(c.reg(0xce24), 0x5555_5555);
    assert_eq!(c.reg(0xce2c), 0x5555_5555);
    assert_eq!(c.reg(i::RX_FLTR_OPT), 0x0300_44be | 23 << 16, "default filter, 23 x 512 B max MPDU");
    assert_eq!(c.reg(i::PLCP_HDR_FLTR) & 0xffff, 0x7f & !0x10, "PLCP checks, VHT SU SIG-B off");
    assert_eq!(c.reg(i::CCA_CONTROL), init::CCA_SET);
    assert_eq!(c.reg(i::WMAC_NAV_CTL), 0x20000 | 0x10000 | 0x400_0000 | 0xc4 << 8);
    assert_eq!(c.reg(0xca00) & 0x7f_0000, 6 << 16);
    assert_eq!(c.reg(0xca1c) & 0xff00, 0x7700);
    assert_eq!(c.reg(i::TRXPTCL_RESP_0) & 0xffff, 0x110a);
    assert_eq!(c.reg(i::TRXPTCL_RESP_0) & 0x1f80_0000, 0x1f80_0000, "response CCA checks on");
    assert_eq!(c.reg(0xc090) & 0xc0, 2 << 6);
    assert_eq!(c.reg(i::RESPBA_CAM_CTRL) & 0x7, 0x4, "BA CAM reset done, SSN select");
    assert_eq!((c.reg(0xce00) >> 16) & 0xfff0, 15 << 4 | 32 << 8, "RX deadlock timeouts");
    assert_eq!(c.reg(0xce00) & 0xf, 1, "RX channel");
    assert_eq!(c.reg(0xc624) & 0xfffd_0000, 4 << 24 | 1 << 18 | 1 << 16);
    assert_eq!(c.reg(0xc6e8) & 0x7f, 0x3f);
    assert_eq!(c.reg(0xc600) & 0x1f, 0x3);
    assert_eq!(c.reg(0xc660) & 0x30, 1 << 4);
    // Interrupt masks (from a zeroed chip each one ends at its set value).
    for (reg, v) in [
        (0x9430, 0x3337), (0x9d2c, 0x3), (0x9bf4, 0x36e), (0x9cf4, 0x8), (0x9ef0, 0x7),
        (0x9f78, 0x0035_0b03), (0x9fb8, 0x0035_0f03), (0x8c38, 0x3f0f_f3ff), (0x9038, 0x3f0f_f3ff),
        (0x9a20, 0x1), (0x8850, 0x0c10_0060), (0x8854, 0x3600_0060), (0x8858, 0x303c_c000),
        (0x9840, 0x1111), (0x9608, 0x1), (0x9628, 0xff), (0x9638, 0x1), (0x966c, 0x1),
        (0xc3e8, 0x1), (0xc6c0, 0x3), (0xc804, 0x7fff_ff06), (0xc870, 0xff00_c000), (0xccf8, 0x3f),
        (0xcef8, 0x3ff), (0xccbc, 0x17f), (0x8520, 0xffff_ffff), (0xc160, 0xffff_ffff),
    ] {
        assert_eq!(c.reg(reg), v, "IMR {reg:#x}");
    }
    assert_eq!(c.reg(0xc164), 0, "CMAC1 error mask untouched (no CMAC1 RX quota)");
    // Release reports to the host.
    assert_eq!(c.reg(0x9408) & 0x3, 0);
    assert_eq!(c.reg(0x9410) & 0x0f00_0000, 0x0f00_0000);
    assert_eq!(c.reg(0x9414), 30 | 255 << 16);
    // RSP_CHK_SIG: NAV checks on, static RTS serving-BW check cleared.
    assert_eq!(c.reg(i::RSP_CHK_SIG) & 0x38_0000, 0x38_0000);
    assert_eq!(c.reg(i::RSP_CHK_SIG) & (1 << 30), 0);
}

#[test]
fn runs_to_completion_with_linux_values() {
    // Reset values the init must clear: the static-RTS check bit, and IMR bits
    // outside the 8852C set masks.
    let (res, c, init) = run(|c| {
        c.regs.insert(i::RSP_CHK_SIG, 1 << 30);
        c.regs.insert(i::TRXPTCL_ERROR_INDICA_MASK, 0x1ff);
    });
    res.unwrap();
    assert!(init.done());
    assert_eq!(init.soft_timeouts, 0);
    check_linux_values(&c);
    assert_eq!(c.reg(i::PREBKF_CFG_0) & 0x1f, 0x18, "24 us pre-backoff without TX partial mode");
    println!("[gate.wifi.rtw.init] mac init ok writes={} polls={}", c.writes.len(), init.polls);
}

#[test]
fn tx_partial_mode_keeps_the_prebackoff() {
    let (res, c, _) = run(|c| {
        c.regs.insert(i::SEC_ENG_CTRL, i::TX_PARTIAL_MODE);
        c.regs.insert(i::PREBKF_CFG_0, 0x5);
    });
    res.unwrap();
    assert_eq!(c.reg(i::PREBKF_CFG_0), 0x5);
    assert_ne!(c.reg(i::SEC_ENG_CTRL) & i::TX_PARTIAL_MODE, 0, "8852C over PCIe leaves partial mode alone");
}

/// The parts run in Linux's order (first write of each representative register).
#[test]
fn follows_linux_order() {
    let (res, c, _) = run(|_| {});
    res.unwrap();
    let first = |reg: u32| c.writes.iter().position(|w| w.0 & !3 == reg & !3)
        .unwrap_or_else(|| panic!("{reg:#x} never written"));
    let order = [
        0x0000,               // SYS_FUNC_EN (byte 0x2): enable_bb_rf
        i::AFE_OFF_CTRL1,
        r::DMAC_FUNC_EN,      // sys_init
        i::CK_EN,
        r::WDE_PKTBUF_CFG,    // dle_init
        0x9040,
        i::TXPKTCTL_B0_PRELD_CFG0,
        0x1710,               // hfc
        i::PUB_PAGE_CTRL1,
        i::SS_CTRL,           // sta_sch
        i::ACTION_FWD0,       // mpdu_proc
        i::SEC_MPDU_PROC,     // sec_eng
        i::PREBKF_CFG_1,      // cmac: scheduler
        i::ADDR_CAM_CTRL,
        i::MGNT_FLTR,
        i::CCA_CONTROL,
        i::WMAC_NAV_CTL,
        i::RX_SR_CTRL,
        i::TCR0,
        i::RXTRIG_TEST_USER_2,
        0xce00,               // rmac: RCR / DLK_PROTECT_CTL
        i::TX_SUB_CARRIER_VALUE,
        i::SIFS_SETTING,      // ptcl
        i::WDRLS_ERR_IMR,     // DMAC IMR
        i::LA_ERRFLAG,
        i::SCHEDULE_ERR_IMR,  // CMAC IMR
        i::TRXPTCL_ERROR_INDICA_MASK,
        i::DMAC_ERR_IMR,      // err_imr_ctrl
        i::WDRLS_CFG,         // set_host_rpr
    ];
    let pos: Vec<usize> = order.iter().map(|&reg| first(reg)).collect();
    for w in pos.windows(2).zip(order.windows(2)) {
        assert!(w.0[0] < w.0[1], "{:#x} before {:#x}", w.1[0], w.1[1]);
    }
    // The 8852C RSP_CHK_SIG clear is the last write; every IMR is cleared before it is set.
    assert_eq!(c.writes.last().unwrap().0, i::RSP_CHK_SIG);
    let wde = c.writes.iter().filter(|w| w.0 == i::WDE_ERR_IMR).map(|w| w.1).collect::<Vec<_>>();
    assert_eq!(wde, [0, 0x3f0f_f3ff]);
    // Byte and halfword registers are written at their width.
    assert!(c.writes.contains(&(i::SYS_FUNC_EN, 0x3, 1)));
    assert!(c.writes.contains(&(i::RX_SR_CTRL, 0, 1)));
    assert!(c.writes.contains(&(i::PLCP_HDR_FLTR, 0x7f, 2)));
    assert!(c.writes.iter().any(|w| w.0 == i::DLK_PROTECT_CTL && w.2 == 2));
}

#[test]
fn stuck_station_scheduler_names_its_step() {
    let (res, _, init) = run(|c| { c.busy.insert(i::SS_CTRL, 0); });
    match res.unwrap_err() {
        Error::Step(part, e) => {
            assert_eq!(part, "sta sch init");
            assert_eq!(e.name, "sta sch ready");
            assert_eq!(e.failure, Failure::Timeout);
        }
        e => panic!("{e:?}"),
    }
    assert_eq!(init.current(), Some("sta sch init"));
}

#[test]
fn dle_that_never_comes_up_times_out() {
    let (res, _, _) = run(|c| { c.busy.insert(r::PLE_INI_STATUS, 0); });
    match res.unwrap_err() {
        Error::Step("dle init", e) => { assert_eq!(e.name, "ple ready"); assert_eq!(e.failure, Failure::Timeout); }
        e => panic!("{e:?}"),
    }
}

#[test]
fn address_cam_that_never_clears_times_out() {
    let (res, _, _) = run(|c| { c.busy.insert(i::ADDR_CAM_CTRL, i::ADDR_CAM_CLR); });
    match res.unwrap_err() {
        Error::Step("cmac init", e) => assert_eq!((e.name, e.failure), ("addr cam cleared", Failure::Timeout)),
        e => panic!("{e:?}"),
    }
}

#[test]
fn dead_dmac_is_refused() {
    let (res, _, _) = run(|c| { c.busy.insert(r::DMAC_FUNC_EN, 0xeaea_eaea); });
    match res.unwrap_err() {
        Error::Step("dle init", e) => { assert_eq!(e.name, "dle: dmac on"); assert_eq!(e.failure, Failure::State(0xeaea_eaea)); }
        e => panic!("{e:?}"),
    }
}

#[test]
fn flow_control_accounting_mismatch_fails() {
    let (res, _, _) = run(|c| c.hfc_lost_pages = 5);
    assert_eq!(res.unwrap_err(), Error::Check("hfc public pages", 3228 - 5));
}

/// Linux only warns when the BA CAM reset does not finish; so does this.
#[test]
fn ba_cam_reset_timeout_is_only_counted() {
    let (res, _, init) = run(|c| { c.busy.insert(i::RESPBA_CAM_CTRL, i::S_AX_BACAM_RST_ALL); });
    res.unwrap();
    assert_eq!(init.soft_timeouts, 1);
    assert_eq!(init.last_soft_timeout, Some("ba cam reset done"));
}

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

/// From a powered-off card: firmware boot, then the MAC init re-plans the
/// packet memory from download mode to normal mode and opens flow control.
#[test]
fn runs_after_firmware_boot() {
    const REGION: u64 = 8 << 20;
    let raw = image_bytes();
    let img = Image::parse(&raw, None).unwrap();
    let l = Layout::standard(REGION).unwrap();
    let mut chip = SimChip::new();
    chip.rom_strict = true;
    chip.regs.insert(r::SYS_CFG1, 1 << 12);
    let mut mem = Memory::new(REGION as usize);
    chip.attach(mem.clone());
    pcie::post_rx_buffers(&mut mem, &l, BUS_BASE);
    let mut b = Boot::new(&img, 2020, l, BUS_BASE, 1);
    let mut now = 0u64;
    loop {
        match b.advance(&mut chip, &mut mem, now).unwrap() {
            Progress::Done => break,
            Progress::More { wait_us } => now += wait_us.max(1) as u64,
        }
    }
    assert_eq!(chip.reg(r::PLE_PKTBUF_CFG) & r::PKTBUF_CFG_MASK, 2544 << 16 | 16 << 8 | 1, "download plan before");
    let (res, init, us) = run_on(&mut chip);
    res.unwrap();
    assert!(init.done());
    check_linux_values(&chip);
    println!("[gate.wifi.rtw.init] after boot ok init_us={us}");
}
