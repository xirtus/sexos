// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The PHY dm init (`dm`) and the RF register access (`rf`) on the
//! simulated chip (the RF calibrations inside it have their own tests in
//! tests/rfk.rs): the parts run in Linux `rtw89_phy_dm_init`'s order and
//! stop at the NCTL gate, the TX/RX path setup ends it, the registers
//! end at Linux's values (checked against presets, so every mask shows),
//! the efuse-derived values follow Linux's formulas, RF reads and masked
//! writes use the SWSI bit layout, and a stuck SWSI or analog block is
//! counted, not fatal (as in Linux).
mod sim;
use sex_wifi_rtw::dm::{self, Cfo, Dig, Dm, DmStep, Inputs, Part, RxAntenna, RxConfig};
use sex_wifi_rtw::dm_regs as d;
use sex_wifi_rtw::efuse;
use sex_wifi_rtw::phy::{RfPath, CR_BASE};
use sex_wifi_rtw::regs as r;
use sex_wifi_rtw::rf::{RfIo, RfOp, RfPoll};
use sex_wifi_rtw::rfk::Cal;
use sex_wifi_rtw::rfk_regs as k;
use sex_wifi_rtw::seq::{Progress, Sequence};
use sim::SimChip;

const INPUTS: Inputs = Inputs { xtal_cap: 0x3a, thermal_trim: Some([0x1b, 0x06]), pa_bias_trim: Some([0xa5, 0x3c]),
    rx: RxConfig::CHIP_DEFAULT };
const NO_TRIMS: Inputs = Inputs { xtal_cap: 0x3a, thermal_trim: None, pa_bias_trim: None, rx: RxConfig::CHIP_DEFAULT };

/// The RF registers the dm init's own parts use (thermal meter, trims).
/// Every other RF operation belongs to the calibrations (tests/rfk.rs).
fn dm_rf(addr: u8) -> bool { matches!(addr, 0x42 | 0x43 | 0x60) }

/// A chip whose thermal meters read 0x2a (path A) and 0x30 (path B), and
/// whose RF calibrations answer.
fn chip() -> SimChip {
    let mut c = SimChip::new();
    c.rfk_ready();
    c.rf[0][0x42] = 0x2a << 1;
    c.rf[1][0x42] = 0x30 << 1;
    c
}

/// Runs to the end, passing the gate. Returns each gate with the number
/// of register writes done when it was reached, and the time spent.
fn run(dm: &mut Dm, c: &mut SimChip) -> (Vec<(Part, usize)>, u64) {
    let mut gates = Vec::new();
    let mut now = 0u64;
    for _ in 0..1_000_000 {
        match dm.advance(c, now).unwrap() {
            DmStep::More { wait_us } => now += wait_us.max(1) as u64,
            DmStep::Gate(g) => {
                gates.push((g, c.writes.len()));
                assert!(dm.pass(g));
            }
            DmStep::Done => return (gates, now),
        }
    }
    panic!("dm init never ended, at {:?}", dm.part());
}

fn first_write(c: &SimChip, off: u32) -> usize {
    c.writes.iter().position(|w| w.0 == off).unwrap_or_else(|| panic!("no write to {off:#x}"))
}

/// The first SWSI write to an RF address.
fn first_rf_write(c: &SimChip, addr: u32) -> usize {
    c.writes.iter().position(|w| w.0 == CR_BASE + d::R_SWSI_DATA_V1 && (w.1 >> 20) & 0xff == addr).unwrap()
}

#[test]
fn parts_run_in_linux_order_and_stop_at_the_gate() {
    let mut c = chip();
    let mut dm = Dm::new(INPUTS);
    assert_eq!(dm.part(), Part::StatInit);
    // Nothing passes a gate but the caller, and only the gate it stands at.
    assert!(!dm.pass(Part::Nctl));
    assert!(!dm.pass(Part::StatInit));
    let mut now = 0;
    let at_nctl = loop {
        match dm.advance(&mut c, now).unwrap() {
            DmStep::More { wait_us } => now += wait_us.max(1) as u64,
            other => break other,
        }
    };
    assert_eq!(at_nctl, DmStep::Gate(Part::Nctl));
    let writes = c.writes.len();
    assert_eq!(dm.advance(&mut c, now).unwrap(), DmStep::Gate(Part::Nctl), "asking again changes nothing");
    assert_eq!(c.writes.len(), writes);
    assert!(!dm.pass(Part::RfkInit), "not the gate it stands at");
    assert!(!dm.pass(Part::CfgTxrxPath));
    assert_eq!(dm.part(), Part::Nctl);

    let (gates, _) = run(&mut dm, &mut c);
    let order: Vec<Part> = gates.iter().map(|g| g.0).collect();
    assert_eq!(order, vec![Part::Nctl], "the calibrations and the TX/RX path setup are no gates");
    assert_eq!(gates[0].1, writes);
    assert_eq!(dm.part(), Part::Done);
    assert_eq!(dm.current(), None);
    assert_eq!(dm.rfk().cal(), Cal::Done);
    assert_eq!(dm.advance(&mut c, 0).unwrap(), DmStep::Done, "asking again changes nothing");

    // rtw89_phy_dm_init's order, by the first write of each call.
    let marks = [
        ("stat_init: thermal trigger", first_rf_write(&c, d::RR_TM)),
        ("bb_sethw", first_write(&c, CR_BASE + d::R_DBCC_80P80_SEL_EVM_RPT)),
        ("bb_sethw: macid", first_write(&c, d::R_AX_PWR_MACID_LMT_TABLE0)),
        ("bb_sethw: gpio", first_write(&c, CR_BASE + 0x5868)),
        ("env_monitor: ccx", first_write(&c, CR_BASE + d::R_CCX)),
        ("env_monitor: ifs", first_write(&c, CR_BASE + d::R_IFS_T1)),
        ("physts", first_write(&c, CR_BASE + d::R_PLCP_HISTOGRAM)),
        ("dig", first_write(&c, CR_BASE + d::R_SEG0R_PD)),
        ("cfo: crystal", first_write(&c, r::WLAN_XTAL_SI_CTRL)),
        ("cfo: dcfo", first_write(&c, CR_BASE + d::R_DCFO_OPT)),
        ("edcca", first_write(&c, CR_BASE + d::R_TX_COLLISION_T2R_ST)),
        // rtw8852c_rfk_init: RCK, DACK, RX DCK.
        ("rfk: rck", first_rf_write(&c, k::RR_RCKC)),
        ("rfk: dack", first_write(&c, CR_BASE + k::R_DRCK)),
        ("rfk: rx dck", first_rf_write(&c, k::RR_DCK)),
        ("txpwr ref", first_write(&c, d::R_AX_PWR_RATE_CTRL)),
        ("thermal trim", first_rf_write(&c, d::RR_TM2)),
        ("pa bias trim", first_rf_write(&c, d::RR_BIASA)),
        ("cfg txrx path", first_write(&c, CR_BASE + k::R_CHBW_MOD)),
    ];
    for pair in marks.windows(2) {
        assert!(pair[0].1 < pair[1].1, "{} must come before {}", pair[0].0, pair[1].0);
    }
    assert!(marks[10].1 < gates[0].1 && gates[0].1 <= marks[11].1, "the NCTL gate sits between EDCCA and the calibrations");
    // The last RF write of the calibrations (RR_RSV1 restored) comes before the TX power reference.
    let last_rsv1 = c.writes.iter().rposition(|w| w.0 == CR_BASE + d::R_SWSI_DATA_V1 && (w.1 >> 20) & 0xff == k::RR_RSV1).unwrap();
    assert!(last_rsv1 < marks[14].1, "rfk init ends before the TX power reference");
    assert_eq!(c.writes.len() - marks[17].1, 27, "the TX/RX path setup's 27 writes are the last");
    // The enum's order is the run order.
    let parts = [Part::StatInit, Part::BbSethw, Part::EnvMonitor, Part::PhystsParsing, Part::DigInit, Part::CfoInit,
        Part::EdccaInit, Part::Nctl, Part::RfkInit, Part::TxpwrCtrl, Part::PowerTrim, Part::CfgTxrxPath, Part::Done];
    assert!(parts.windows(2).all(|p| p[0] < p[1]));
    assert_eq!(parts.iter().filter(|p| p.is_gate()).count(), 1);
    println!("[gate.wifi.rtw.dm] dm init ok writes={} rf_ops={}", c.writes.len(), c.rf_log.len());
}

#[test]
fn registers_hold_linux_values() {
    let mut c = chip();
    let bbr = |reg: u32| CR_BASE + reg;
    // Presets: all ones where a field must be cleared or kept.
    for reg in [0x5868, 0x7868, 0x5894, 0x7894, d::R_SEG0R_PD, d::R_BMODE_PDTH_EN_V1, d::R_BMODE_PDTH_V1,
        d::R_PATH0_P20_FOLLOW_BY_PAGCUGC_V1, d::R_PATH1_S20_FOLLOW_BY_PAGCUGC_V1, d::R_DCFO_WEIGHT, d::R_DCFO,
        d::R_TX_COLLISION_T2R_ST, 0x5804, 0x7808] {
        c.regs.insert(bbr(reg), 0xffff_ffff);
    }
    c.regs.insert(bbr(d::R_CCX), 0xffff_ff70);
    for slot in 0..16 { c.regs.insert(bbr(d::R_PHY_STS_BITMAP_SEARCH_FAIL + slot * 4), 0xf0); }
    c.regs.insert(d::R_AX_PWR_MACID_LMT_TABLE0, 0x1111_1111);
    c.regs.insert(d::R_AX_PWR_MACID_LMT_TABLE127, 0x2222_2222);
    c.regs.insert(d::R_AX_PWR_MACID_LMT_TABLE127 + 4, 0x3333_3333);
    c.regs.insert(d::R_AX_PWR_UL_CTRL2, 0x0776_3333);
    c.regs.insert(d::R_AX_PWR_RATE_CTRL, 0xffff_ffff);
    c.regs.insert(bbr(d::R_RPL_BIAS_COMP), 0x1234_56f0);
    c.regs.insert(bbr(d::R_RPL_BIAS_COMP1), 0x0000_0005);
    let mut dm = Dm::new(INPUTS);
    run(&mut dm, &mut c);
    let bb = |reg: u32| c.reg(CR_BASE + reg);

    // rtw8852c_bb_sethw.
    assert_eq!(bb(0x0a10) & 1, 1);
    assert_eq!(bb(0x2a10) & 1, 1);
    assert_eq!(c.reg(0xd36c), 0);
    assert_eq!(c.reg(0xd568), 0);
    assert_eq!(c.reg(0xd56c), 0x3333_3333, "the table ends at entry 127");
    let macid: Vec<u32> = c.writes.iter().filter(|w| (0xd36c..=0xd568).contains(&w.0)).map(|w| w.0).collect();
    assert_eq!(macid, (0..128).map(|i| 0xd36c + 4 * i).collect::<Vec<u32>>());
    // TRSW: A set, X and SO cleared; the eight two-bit maps in 31:16 are
    // 01 (TRSW_B) where TRSW TX and RX are both 0, else 10 (TRSW).
    assert_eq!(bb(0x5868), 0xa9a9_ff1b);
    assert_eq!(bb(0x7868), 0xa9a9_ff1b);
    assert_eq!([bb(0x5880), bb(0x5884), bb(0x7880), bb(0x7884)], [0x7777_7777; 4]);
    assert_eq!([bb(0x0334), bb(0x0338), bb(0x033c), bb(0x0340)], [0xffff_ffff, 0, 0, 0]);
    // RFM: PAPE 0, TRSW 4, LNAON 8, one byte each; the top byte is kept.
    assert_eq!(bb(0x5894), 0xff08_0400);
    assert_eq!(bb(0x7894), 0xff08_0400);
    assert_eq!(dm.state.rpl_offset_base, [-16, 5]);

    // rtw89_phy_env_monitor_init: CCX on, trigger option, measurement
    // trigger, EDCCA option 0; IFS-CLM thresholds for 64/256/1024/4096 us
    // in 32 us units, every region and the collection enabled.
    assert_eq!(bb(0x0c00), 0xffff_ff07);
    assert_eq!([bb(0x0c2c), bb(0x0c30), bb(0x0c34), bb(0x0c38)], [0x0002_8000, 0x0008_8003, 0x0020_8009, 0x0080_8021]);
    assert_eq!(bb(0x0c28), 1 << 12);

    // rtw89_physts_parsing_init: no status on fail/break; per page bitmap.
    assert_eq!(bb(0x0738), 0xc);
    let page = |slot: u32| bb(0x073c + slot * 4);
    for slot in [0, 1, 2, 3, 4, 5, 8] { assert_eq!(page(slot), 0xf0, "page {slot} is rewritten unchanged"); }
    assert_eq!([page(6), page(7)], [0x20f0; 2], "HE MU, VHT MU: IE13");
    assert_eq!(page(9), 0x20f2, "trigger-based PPDU (page 10, one slot down): IE13 and IE1");
    assert_eq!(page(10), 0x0002, "CCK: IE4..7 off, IE1 on");
    assert_eq!(page(11), 0, "legacy OFDM: IE4..7 off");
    assert_eq!([page(12), page(13), page(14)], [1 << 20; 3], "HT, VHT, HE: IE4..7 off, IE20 on");
    assert_eq!(page(15), 0xf0, "no EHT page on this chip");
    let bitmap_writes: Vec<u32> = c.writes.iter().filter(|w| (CR_BASE + 0x73c..CR_BASE + 0x77c).contains(&w.0)).map(|w| w.0 - CR_BASE).collect();
    assert_eq!(bitmap_writes, (0..15).map(|s| 0x73c + 4 * s).collect::<Vec<u32>>());

    // rtw89_phy_dig_init: PD lower bounds off; CCK bound -128 (0x80).
    assert_eq!(bb(0x481c), 0xdfff_f83f);
    assert_eq!(bb(0x4b74), 0xbfff_ffff);
    assert_eq!(bb(0x4b64), 0x80ff_ffff);
    assert_eq!(bb(0x4c24), 0xffff_ffdf);
    assert_eq!(bb(0x4cec), 0xffff_ffdf);
    assert_eq!(dm.state.dig, Dig::reset());

    // rtw89_phy_cfo_init: both crystal capacitances, then DCFO.
    assert_eq!([c.xtal[0x05], c.xtal[0x04]], [0x3a, 0x3a]);
    assert_eq!((dm.report.sc_xo, dm.report.sc_xi), (0x3a, 0x3a));
    assert_eq!(dm.state.cfo, Cfo { crystal_cap_default: 0x3a, crystal_cap: 0x3a, def_x_cap: 0x3a, x_cap_ub: 0x7a, x_cap_lb: 1, x_cap_ofst: 0 });
    assert_eq!(bb(0x4494), 1 << 29);
    assert_eq!(bb(0x4490), 0xf8ff_ffff);
    assert_eq!(bb(0x4264), 0xffff_ff01);
    assert_eq!(c.reg(0xd248), 0x0776_3330, "UL CFO field cleared");

    // rtw89_phy_edcca_init.
    assert_eq!(bb(0x0c70), 0xfe9f_ffff);

    // rtw8852c_set_txpwr_ref(0): bits 27:10 of the rate control cleared;
    // 27-bit references, the same word for OFDM and CCK on both paths.
    assert_eq!(c.reg(0xd200), 0xf000_03ff);
    assert_eq!([bb(0x5804), bb(0x7804), bb(0x5808), bb(0x7808)], [0xfab2_7000, 0x02b2_7000, 0x02b2_7000, 0xfab2_7000]);

    // Thermal meter: triggered (bit 19 left high), value corrected by the trim.
    assert_eq!(c.rf[0][0x42], 1 << 19 | 0x2a << 1);
    assert_eq!(dm.state.thermal, [0x22, 0x30], "path A's trim says the meter reads 8 high");
    assert_eq!([dm.state.avg_thermal[0].read(), dm.state.avg_thermal[1].read()], [0x22, 0x30]);
    assert_eq!(dm.state.last_thermal_max, 0x30);
    // rtw8852c_power_trim.
    assert_eq!([c.rf[0][0x43], c.rf[1][0x43]], [0xd << 16, 0x3 << 16]);
    assert_eq!([c.rf[0][0x60], c.rf[1][0x60]], [0xa << 16 | 0x5 << 12, 0x3 << 16 | 0xc << 12]);
    assert_eq!(dm.report.trim_writes, 6);
    assert_eq!((dm.report.rf_busy_timeouts, dm.report.xtal_timeouts), (0, 0));
}

#[test]
fn rf_operations_follow_linux_order_and_timing() {
    let mut c = chip();
    let mut dm = Dm::new(INPUTS);
    // Time of every SWSI operation.
    let mut times = Vec::new();
    let mut now = 0u64;
    loop {
        let before = c.rf_log.len();
        let step = dm.advance(&mut c, now).unwrap();
        for op in &c.rf_log[before..] { if dm_rf(op.2) { times.push(now); } }
        match step {
            DmStep::More { wait_us } => now += wait_us.max(1) as u64,
            DmStep::Gate(g) => { dm.pass(g); }
            DmStep::Done => break,
        }
    }
    let tri = d::RR_TM_TRI;
    let want = vec![
        // rtw8852c_get_thermal, path A then B: trigger 1, 0, 1, then the read.
        (false, 0, 0x42, tri, tri), (false, 0, 0x42, tri, 0), (false, 0, 0x42, tri, tri), (true, 0, 0x42, 0xfffff, tri | 0x2a << 1),
        (false, 1, 0x42, tri, tri), (false, 1, 0x42, tri, 0), (false, 1, 0x42, tri, tri), (true, 1, 0x42, 0xfffff, tri | 0x30 << 1),
        // rtw8852c_thermal_trim, both paths; then rtw8852c_pa_bias_trim: 2.4 GHz, 5 GHz per path.
        (false, 0, 0x43, 0xf0000, 0xd0000), (false, 1, 0x43, 0xf0000, 0x30000),
        (false, 0, 0x60, 0x0f000, 0x05000), (false, 0, 0x60, 0xf0000, 0xa0000),
        (false, 1, 0x60, 0x0f000, 0x0c000), (false, 1, 0x60, 0xf0000, 0x30000),
    ];
    // (Between the thermal meter and the trims sit the calibrations' operations.)
    let own: Vec<_> = c.rf_log.iter().copied().filter(|op| dm_rf(op.2)).collect();
    assert_eq!(own, want);
    let cal = |op: &(bool, u8, u8, u32, u32)| !dm_rf(op.2);
    let (first, last) = (c.rf_log.iter().position(cal).unwrap(), c.rf_log.iter().rposition(cal).unwrap());
    assert_eq!((first, c.rf_log.len() - 1 - last), (8, 6), "the calibrations run in one block after the meter, before the trims");
    assert!(c.rf_log[first..=last].iter().all(cal));
    assert!(times[3] - times[2] >= 200, "the meter gets 200 us after its trigger");
    assert!(times[7] - times[6] >= 200);
    assert!(times[3] - times[2] < 300);
}

#[test]
fn efuse_values_follow_linux_formulas() {
    // A logical map and a phycap stretch as the efuse read produces them.
    let mut log = [0xffu8; efuse::LOGICAL_SIZE];
    log[0x2b9] = 0xc5; // crystal capacitance: only 7 bits count
    let mut cap = [0xffu8; efuse::PHYCAP_SIZE];
    let at = |addr: u32| (addr - efuse::PHYCAP_ADDR) as usize;
    cap[at(0x5df)] = 0x14; // path A thermal trim: 8 off, positive, value 2
    cap[at(0x5dc)] = 0x0f; // path B: sign, value 7
    cap[at(0x5de)] = 0x72; // path A PA bias: 2.4 GHz 2, 5 GHz 7
    let e = efuse::Efuse { autoload_ok: true, info: efuse::parse_logical(&log), phycap: efuse::parse_phycap(&cap) };
    let inputs = Inputs::from_efuse(&e);
    assert_eq!(inputs, Inputs { xtal_cap: 0xc5, thermal_trim: Some([0x14, 0x0f]), pa_bias_trim: Some([0x72, 0xff]),
        rx: RxConfig::CHIP_DEFAULT });

    let mut c = chip();
    let mut dm = Dm::new(inputs);
    run(&mut dm, &mut c);
    // rtw89_phy_cfo_init: default = xtal_cap & 0x7f; bounds default +/- 64 inside 1..=0x7f.
    assert_eq!(dm.state.cfo, Cfo { crystal_cap_default: 0x45, crystal_cap: 0x45, def_x_cap: 0x45, x_cap_ub: 0x7f, x_cap_lb: 5, x_cap_ofst: 0 });
    assert_eq!([c.xtal[0x05], c.xtal[0x04]], [0x45, 0x45]);
    // rtw8852c_get_thermal: path A +8, path B as read.
    assert_eq!(dm.state.thermal, [0x32, 0x30]);
    // rtw8852c_thermal_trim: sign to bit 3, the 3-bit value below.
    assert_eq!([c.rf[0][0x43] >> 16, c.rf[1][0x43] >> 16], [0x2, 0xf]);
    // rtw8852c_pa_bias_trim runs for both paths once either byte is programmed.
    assert_eq!([c.rf[0][0x60], c.rf[1][0x60]], [0x7 << 16 | 0x2 << 12, 0xf << 16 | 0xf << 12]);

    // A blank efuse: no trim writes at all, the meter value is used as read,
    // and the crystal default is the masked 0xff.
    let blank = efuse::Efuse { autoload_ok: true, info: efuse::parse_logical(&[0xff; efuse::LOGICAL_SIZE]),
        phycap: efuse::parse_phycap(&[0xff; efuse::PHYCAP_SIZE]) };
    let inputs = Inputs::from_efuse(&blank);
    assert_eq!(inputs, Inputs { xtal_cap: 0xff, thermal_trim: None, pa_bias_trim: None, rx: RxConfig::CHIP_DEFAULT });
    let mut c = chip();
    let mut dm = Dm::new(inputs);
    run(&mut dm, &mut c);
    assert_eq!(dm.state.thermal, [0x2a, 0x30]);
    assert_eq!(dm.report.trim_writes, 0);
    assert!(c.rf_log.iter().all(|op| op.2 == 0x42 || !dm_rf(op.2)), "of the dm init's own registers only the thermal meter is touched");
    assert_eq!(dm.state.cfo, Cfo { crystal_cap_default: 0x7f, crystal_cap: 0x7f, def_x_cap: 0x7f, x_cap_ub: 0x7f, x_cap_lb: 0x3f, x_cap_ofst: 0 });
    assert_eq!(Cfo::new(0x10).x_cap_ub, 0x50);
    assert_eq!(Cfo::new(0x10).x_cap_lb, 1);

    // A chip that reads the capacitance back differently: the read-back wins.
    let mut c = chip();
    c.xtal_reads = Some(3);
    let mut dm = Dm::new(NO_TRIMS);
    let mut now = 0;
    loop {
        match dm.advance(&mut c, now).unwrap() {
            DmStep::More { wait_us } => now += wait_us.max(1) as u64,
            DmStep::Gate(_) => break,
            DmStep::Done => unreachable!(),
        }
        if dm.part() == Part::CfoInit && c.xtal[0x04] == 0x3a { c.xtal[0x04] = 0x38; }
    }
    assert_eq!((dm.state.cfo.crystal_cap, dm.state.cfo.x_cap_ofst), (0x38, -2));
    assert_eq!((dm.report.sc_xo, dm.report.sc_xi), (0x3a, 0x38));
}

/// Runs one RF operation to its end; returns the result and the time taken.
fn rf(io: &mut RfIo, c: &mut SimChip, op: RfOp) -> (Option<u32>, u64) {
    let mut now = 0u64;
    loop {
        match io.run(c, op, now) {
            RfPoll::More { wait_us } => now += wait_us as u64,
            RfPoll::Done(v) => return (v, now),
        }
    }
}

#[test]
fn rf_access_uses_the_swsi_bit_layout() {
    let mut c = SimChip::new();
    let mut io = RfIo::new();
    c.rf[1][0x42] = 0xabcde;
    c.regs.insert(CR_BASE + d::R_SWSI_BIT_MASK_V1, 0xfff0_0000);
    c.regs.insert(CR_BASE + d::R_SWSI_READ_ADDR_V1, 0xffff_f800);

    // Masked write: the mask goes to the bit-mask register (its upper bits
    // kept), then the data word with bit 31, path 30:28, address 27:20 and
    // the value shifted to the field.
    let (v, _) = rf(&mut io, &mut c, RfOp::Write { path: RfPath::B, addr: 0x42, mask: 0x0ff00, data: 0x12 });
    assert_eq!(v, Some(0));
    assert_eq!(c.writes, vec![(CR_BASE + 0x374, 0xfff0_ff00, 4), (CR_BASE + 0x370, 1 << 31 | 1 << 28 | 0x42 << 20 | 0x12 << 8, 4)]);
    assert_eq!(c.rf[1][0x42], 0xa12de);
    // Full write: no bit-mask write, no enable bit.
    c.writes.clear();
    rf(&mut io, &mut c, RfOp::Write { path: RfPath::A, addr: 0xef, mask: 0xfffff, data: 0x80000 });
    assert_eq!(c.writes, vec![(CR_BASE + 0x370, 0xef << 20 | 0x80000, 4)]);
    assert_eq!(c.rf[0][0xef], 0x80000);

    // Read: path 10:8 and address 7:0 into the read-address register (the
    // rest kept), 2 us, then the field out of the status word.
    c.writes.clear();
    let (v, took) = rf(&mut io, &mut c, RfOp::Read { path: RfPath::B, addr: 0x42, mask: 0x0ff00 });
    assert_eq!(v, Some(0x12));
    assert_eq!(c.writes, vec![(CR_BASE + 0x378, 0xffff_f800 | 0x142, 4)]);
    assert_eq!(took, 2);
    assert_eq!(rf(&mut io, &mut c, RfOp::Read { path: RfPath::B, addr: 0x42, mask: 0xfffff }).0, Some(0xa12de));
    // "Read data done" late: polled every 1 us.
    c.swsi_read_reads = Some(5);
    let (v, took) = rf(&mut io, &mut c, RfOp::Read { path: RfPath::A, addr: 0xef, mask: 0x80000 });
    assert_eq!((v, took), (Some(1), 2 + 5));
    c.swsi_read_reads = Some(0);

    // Bit 16 of the address: the direct window of the path (BB + 0xe000 /
    // 0xf000 + 4 * address), a plain masked read-modify-write, 1 us settle.
    c.writes.clear();
    c.regs.insert(0x1_f014, 0xfff1_2345);
    let (v, took) = rf(&mut io, &mut c, RfOp::Write { path: RfPath::B, addr: 0x1_0005, mask: 0x00ff0, data: 0xab });
    assert_eq!((v, took), (Some(0), 1));
    assert_eq!(c.writes, vec![(0x1_f014, 0xfff1_2ab5, 4)]);
    assert_eq!(rf(&mut io, &mut c, RfOp::Read { path: RfPath::B, addr: 0x1_0005, mask: 0xff000 }), (Some(0x12), 0));
    assert_eq!(rf(&mut io, &mut c, RfOp::Read { path: RfPath::A, addr: 0x1_0005, mask: 0xfffff }).0, Some(0));
    assert_eq!((io.reads, io.writes, io.busy_timeouts), (5, 3, 0));

    // SWSI busy: waited for (1 us polls), then used.
    c.swsi_busy_reads = 4;
    rf(&mut io, &mut c, RfOp::Write { path: RfPath::A, addr: 0x10, mask: 0xfffff, data: 1 });
    let (v, took) = rf(&mut io, &mut c, RfOp::Write { path: RfPath::A, addr: 0x10, mask: 0xfffff, data: 2 });
    assert_eq!((v, took, c.rf[0][0x10]), (Some(0), 4, 2));
    c.swsi_busy_reads = 0;
}

#[test]
fn stuck_swsi_gives_up_after_30us() {
    let mut c = SimChip::new();
    let mut io = RfIo::new();
    // Write-busy stuck: a write is dropped, a read gives nothing.
    c.busy.insert(CR_BASE + d::R_SWSI_V1, d::B_SWSI_W_BUSY_V1);
    let (v, took) = rf(&mut io, &mut c, RfOp::Write { path: RfPath::A, addr: 0x42, mask: 0xfffff, data: 1 });
    assert_eq!((v, took), (None, 30));
    assert!(c.writes.is_empty());
    assert_eq!(rf(&mut io, &mut c, RfOp::Read { path: RfPath::A, addr: 0x42, mask: 0xfffff }), (None, 30));
    assert!(c.writes.is_empty());
    // Read-busy counts as busy too.
    c.busy.insert(CR_BASE + d::R_SWSI_V1, d::B_SWSI_R_BUSY_V1);
    assert_eq!(rf(&mut io, &mut c, RfOp::Read { path: RfPath::A, addr: 0x42, mask: 0xfffff }).0, None);
    // Idle, but the read never completes: 2 us settle + 30 us.
    c.busy.clear();
    c.swsi_read_reads = None;
    assert_eq!(rf(&mut io, &mut c, RfOp::Read { path: RfPath::A, addr: 0x42, mask: 0xfffff }), (None, 32));
    assert_eq!(io.busy_timeouts, 4);
    assert!(io.idle());
}

#[test]
fn stuck_swsi_and_analog_block_are_counted_not_fatal() {
    // Linux logs these and carries on; so does the dm init.
    let mut c = chip();
    c.busy.insert(CR_BASE + d::R_SWSI_V1, d::B_SWSI_W_BUSY_V1);
    c.xtal_reads = None;
    let mut dm = Dm::new(INPUTS);
    let (gates, took) = run(&mut dm, &mut c);
    assert_eq!(gates.len(), 1);
    // 2 paths x (3 triggers + 1 read), 2 thermal trims, 4 PA bias writes;
    // and the calibrations' RF operations, every one dropped (a failed read
    // is 0xffffffff, which ends each RF poll at once and sends the RX DCK
    // through its second toggle): RCK 2 x 11, DACK 12, RX DCK 2 x 42.
    assert_eq!(dm.rfk().state.rf_busy_timeouts, 22 + 12 + 84);
    assert_eq!(dm.report.rf_busy_timeouts, 14 + 118);
    assert_eq!(dm.report.trim_writes, 0);
    assert!(c.rf_log.is_empty());
    // The failed read is 0xffffffff cut to a byte, then trimmed like any value.
    assert_eq!(dm.state.thermal, [0xf7, 0xff]);
    // Two writes and two reads through XTAL SI, 50 ms each; the read-back is 0.
    assert_eq!(dm.report.xtal_timeouts, 4);
    assert!(took >= 200_000);
    assert_eq!((dm.state.cfo.crystal_cap, dm.state.cfo.x_cap_ofst), (0, -0x3a));
    // The register parts still ran.
    assert_eq!(c.reg(CR_BASE + 0x0c70) >> 20 & 0x3f, 0x29);
    assert_eq!(c.reg(CR_BASE + 0x5804), 0x02b2_7000);
}

#[test]
fn txpwr_unit_leaves_linux_values() {
    let mut c = SimChip::new();
    for reg in (0xd908..=0xd960).step_by(4) { c.regs.insert(reg, 0xffff_ffff); }
    c.regs.insert(0xd28c, 0xffff_ffff);
    let mut s = Sequence::new(&dm::INIT_TXPWR_UNIT);
    assert_eq!(s.advance(&mut c, 0).unwrap(), Progress::Done);
    assert_eq!(dm::INIT_TXPWR_UNIT.len(), 59);
    // The three unit words, in Linux's order.
    let head: Vec<(u32, u32)> = c.writes[..3].iter().map(|w| (w.0, w.1)).collect();
    assert_eq!(head, vec![(0xd248, 0x0776_3333), (0xd220, 0x01eb_f000), (0xd240, 0x0002_f8ff)]);
    // rtw8852c_set_txpwr_ul_tb_offset(0): 1TX 0, 2TX -3 dB in quarter steps, four bytes each, interleaved.
    assert_eq!(c.reg(0xd28c), 0);
    assert_eq!(c.reg(0xd290), 0xf4f4_f4f4);
    let ul: Vec<u32> = c.writes[3..11].iter().map(|w| w.0).collect();
    assert_eq!(ul, vec![0xd28c, 0xd290, 0xd28c, 0xd290, 0xd28c, 0xd290, 0xd28c, 0xd290]);
    // rtw8852c_init_tssi_ctrl: 0xd908..=0xd95c cleared, six words set, flat band edge.
    let cleared: Vec<(u32, u32)> = c.writes[11..33].iter().map(|w| (w.0, w.1)).collect();
    assert_eq!(cleared, (0..22).map(|i| (0xd908 + 4 * i, 0)).collect::<Vec<_>>());
    assert_eq!(c.reg(0xd960), 0xffff_ffff, "the block ends at 0xd95c");
    assert_eq!([c.reg(0xd938), c.reg(0xd93c), c.reg(0xd940), c.reg(0xd944), c.reg(0xd94c), c.reg(0xd950)],
        [0x0001_0100, 0x0500_d500, 0x0000_0500, 0x0000_0005, 0x0022_0000, 0x0003_0000]);
    for reg in [0xd908, 0xd90c, 0xd910, 0xd914, 0xd918, 0xd91c, 0xd920, 0xd924, 0xd934] { assert_eq!(c.reg(reg), 0, "{reg:#x}"); }
    let edge: Vec<u32> = c.writes[39..59].iter().map(|w| w.0).collect();
    assert_eq!(edge, vec![0xd91c, 0xd920, 0xd920, 0xd920, 0xd920, 0xd924, 0xd924, 0xd914, 0xd918, 0xd918, 0xd918, 0xd918,
        0xd91c, 0xd91c, 0xd91c, 0xd94c, 0xd934, 0xd934, 0xd938, 0xd934]);
}

/// rtw8852c_bb_cfg_txrx_path, the dm init's last call: end values against
/// presets (so the masks show), and the write order, for each antenna
/// setting the firmware's capability report can leave.
#[test]
fn cfg_txrx_path_leaves_linux_values() {
    let bb = |c: &SimChip, reg: u32| c.reg(CR_BASE + reg);
    let run = |rx: RxConfig, preset: u32| {
        let mut c = SimChip::new();
        for reg in [0x4978, 0x4974, 0x0d18, 0x0d80, 0x58dc, 0x78dc, 0x4738, 0x476c, 0x4778, 0x4aa4, 0x0980, 0x441c, 0x0c6c] {
            c.regs.insert(CR_BASE + reg, preset);
        }
        let mut s = Sequence::new(dm::cfg_txrx_path_steps(rx));
        assert_eq!(s.advance(&mut c, 0).unwrap(), Progress::Done);
        c
    };
    let order = |c: &SimChip| c.writes.iter().map(|w| w.0 - CR_BASE).collect::<Vec<u32>>();

    // Both paths, two streams (the 8852CE as shipped), on 2.4 GHz.
    let c = run(RxConfig::CHIP_DEFAULT, 0);
    assert_eq!(order(&c), vec![
        // rtw8852c_bb_cfg_rx_path(RF_PATH_AB): antenna maps, stream limits.
        0x4978, 0x4974, 0x4974, 0x0d18, 0x0d18, 0x0d80, 0x0d80,
        // rtw8852c_ctrl_btg_bt_rx(true).
        0x4738, 0x4738, 0x476c, 0x4778, 0x4aa4, 0x4aa4, 0x0980, 0x4978, 0x4974, 0x441c, 0x0c6c,
        // TX power reset pulse of path 0 then 1, HE users.
        0x58dc, 0x58dc, 0x78dc, 0x78dc, 0x0d80,
        // rtw8852c_bb_cfg_txrx_path's own stream limits.
        0x0d18, 0x0d18, 0x0d80, 0x0d80,
    ]);
    assert_eq!(bb(&c, 0x4978), 0x3 | 1 << 14, "RX antennas A+B, BT share");
    assert_eq!(bb(&c, 0x4974), 3 << 14 | 3 << 18 | 2 << 22, "1R CCA on both, BT RX antenna B");
    assert_eq!(bb(&c, 0x0d18), 1 << 8 | 1 << 21, "HT and VHT: two streams");
    assert_eq!(bb(&c, 0x0d80), 8 << 6 | 1 << 14 | 1 << 23, "HE: 8 users, two streams, also trigger-based");
    assert_eq!([bb(&c, 0x58dc), bb(&c, 0x78dc)], [0xc000_0000; 2]);
    // The reset pulse: bits 31:30 = 1, then 3.
    let pulses: Vec<u32> = c.writes.iter().filter(|w| w.0 == CR_BASE + 0x58dc).map(|w| w.1).collect();
    assert_eq!(pulses, vec![0x4000_0000, 0xc000_0000]);
    assert_eq!(bb(&c, 0x4738), 1 << 19, "path 0 BT share on, BTG path off");
    assert_eq!(bb(&c, 0x4aa4), 1 << 19 | 1 << 22, "path 1 BT share and BTG path on");
    assert_eq!((bb(&c, 0x476c), bb(&c, 0x4778)), (0x20 << 24, 0x30));
    assert_eq!((bb(&c, 0x0980), bb(&c, 0x441c), bb(&c, 0x0c6c)), (0, 1 << 31, 1 << 21));
    // The same against all-ones: only the fields change.
    let c = run(RxConfig::CHIP_DEFAULT, 0xffff_ffff);
    assert_eq!(bb(&c, 0x4978), 0xffff_fff3);
    assert_eq!(bb(&c, 0x4974), 0xfc8c_ffff);
    assert_eq!(bb(&c, 0x0d18), 0xffbf_fdff);
    assert_eq!(bb(&c, 0x0d80), 0xfcfe_423f);
    assert_eq!(bb(&c, 0x0980), 0xffe1_ffff, "PMAC GNT P1 cleared, P2 kept");
    assert_eq!((bb(&c, 0x476c), bb(&c, 0x4778), bb(&c, 0x4738)), (0x20ff_ffff, 0xffff_ff30, 0xffbf_ffff));

    // Both paths but one stream (a firmware that reports one RX stream).
    let c = run(RxConfig { antenna: RxAntenna::Both, nss: 1 }, 0);
    assert_eq!(c.writes.len(), 27);
    assert_eq!((bb(&c, 0x0d18), bb(&c, 0x0d80)), (0, 8 << 6));
    assert_eq!(bb(&c, 0x4978), 0x3 | 1 << 14);

    // One antenna: its map, one stream, only its own TX power reset, and
    // no BT-shared RX setting.
    for (antenna, map, used, unused) in [(RxAntenna::A, 1, 0x58dc, 0x78dc), (RxAntenna::B, 2, 0x78dc, 0x58dc)] {
        let c = run(RxConfig { antenna, nss: 2 }, 0);
        assert_eq!(order(&c), vec![0x4978, 0x4974, 0x4974, 0x0d18, 0x0d18, 0x0d80, 0x0d80, used, used, 0x0d80,
            0x0d18, 0x0d18, 0x0d80, 0x0d80]);
        assert_eq!(bb(&c, 0x4978), map);
        assert_eq!(bb(&c, 0x4974), map << 14 | map << 18);
        assert_eq!((bb(&c, 0x0d18), bb(&c, 0x0d80)), (0, 8 << 6), "one stream whatever the firmware says");
        assert_eq!((bb(&c, used), bb(&c, unused)), (0xc000_0000, 0));
    }
}
