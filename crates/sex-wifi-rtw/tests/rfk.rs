// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The RF calibrations of the dm init (`rfk`: what Linux
//! `rtw8852c_rfk_init` runs) on the simulated chip: RCK, DACK and RX DCK
//! each complete, in that order; their register operations are Linux's, in
//! Linux's order, with Linux's values; what Linux keeps ends up in
//! `rfk::State`; and a calibration that never reports done is polled as
//! long as Linux polls it, flagged, and stepped past (as in Linux).
mod sim;
use sex_wifi_rtw::phy::{RfPath, CR_BASE};
use sex_wifi_rtw::rfk::{self, Cal, Def, Rfk, RfkStep};
use sex_wifi_rtw::rfk_regs as k;
use sex_wifi_rtw::rfk_tables_8852c as t;
use sim::SimChip;

/// One SWSI operation as the tests compare it: (read, path, address, mask,
/// value written; 0 for a read).
type RfOp = (bool, u8, u8, u32, u32);

fn w(path: u8, addr: u32, mask: u32, value: u32) -> RfOp { (false, path, addr as u8, mask, (value << mask.trailing_zeros()) & mask) }
fn rd(path: u8, addr: u32) -> RfOp { (true, path, addr as u8, 0xfffff, 0) }

/// A chip whose calibrations answer, with RF registers to save and restore.
fn chip() -> SimChip {
    let mut c = SimChip::new();
    c.rfk_ready();
    c.rf[0][0x05] = 0x12345;
    c.rf[1][0x05] = 0x54321;
    c.rf[0][0x00] = 0x30000 | 0x3ab;
    c.rf[1][0x00] = 0x30000 | 0x1cd;
    c
}

struct Run {
    /// Time spent, and time spent inside each calibration.
    now: u64,
    spent: [u64; 3],
    /// Index into `rf_log` / `writes` where DACK and RX DCK started.
    rf_at: [usize; 2],
    writes_at: [usize; 2],
    /// Every phase name seen, in order (without repeats).
    names: Vec<&'static str>,
}

fn run(f: &mut Rfk, c: &mut SimChip) -> Run {
    let mut r = Run { now: 0, spent: [0; 3], rf_at: [0; 2], writes_at: [0; 2], names: Vec::new() };
    let mut cal = Cal::Rck;
    for _ in 0..2_000_000 {
        let step = f.advance(c, r.now);
        if let Some(n) = f.current() { if r.names.last() != Some(&n) { r.names.push(n); } }
        if f.cal() != cal {
            // A call ends where a phase ends, so nothing of the new
            // calibration has run yet.
            cal = f.cal();
            let i = match cal { Cal::Dack => 0, Cal::RxDck => 1, _ => 2 };
            if i < 2 { r.rf_at[i] = c.rf_log.len(); r.writes_at[i] = c.writes.len(); }
        }
        match step {
            RfkStep::More { wait_us } => {
                let i = match f.cal() { Cal::Rck => 0, Cal::Dack => 1, _ => 2 };
                r.spent[i] += wait_us as u64;
                r.now += wait_us as u64;
            }
            RfkStep::Done => return r,
        }
    }
    panic!("rfk init never ended, at {:?} / {:?}", f.cal(), f.current());
}

/// The RF operations from `from` on, reads with their value dropped.
fn rf_ops(c: &SimChip, from: usize) -> Vec<RfOp> {
    c.rf_log[from..].iter().map(|&(read, p, a, m, v)| (read, p, a, m, if read { 0 } else { v })).collect()
}

/// Writes to BB registers proper (not the SWSI words), relative to the BB window.
fn bb_writes(c: &SimChip) -> Vec<(u32, u32)> {
    c.writes.iter().filter(|x| x.0 >= CR_BASE + 0x1000 || matches!(x.0 - CR_BASE, 0x030c | 0x032c))
        .map(|x| (x.0 - CR_BASE, x.1)).collect()
}

/// _rck of one path, as RF operations: save RF 0x05, reset bit off, RX
/// mode, (debug read), trigger, `polls` reads of the done bit, the code
/// read and written back as the whole register, RF 0x05 restored, (two
/// debug reads).
fn rck_ops(p: u8, reg5: u32, polls: usize, code: u32) -> Vec<RfOp> {
    let mut v = vec![rd(p, 0x05), w(p, 0x05, 0x1, 0), w(p, 0x00, 0xf0000, 0x3), rd(p, 0x00), w(p, 0x1b, 0xfffff, 0x240)];
    v.extend(std::iter::repeat(rd(p, 0x1c)).take(polls));
    v.extend([rd(p, 0x1b), w(p, 0x1b, 0xfffff, code), w(p, 0x05, 0xfffff, reg5), rd(p, 0x1b), rd(p, 0x1c)]);
    v
}

#[test]
fn generated_tables_match_their_source() {
    assert_eq!(t::LINUX_COMMIT, sex_wifi_rtw::tables_8852c::LINUX_COMMIT);
    assert_eq!((t::TABLES, t::ALL.len()), (56, 56));
    assert_eq!(t::ALL.iter().map(|x| x.len()).sum::<usize>(), t::ROWS);
    assert_eq!(t::ROWS, 496);
    // FNV-1a over (kind, [path,] addr, mask, data) as the generator hashed the source.
    let mut h = 0x811c9dc5u32;
    let mut word = |x: u32| for b in x.to_le_bytes() { h = (h ^ b as u32).wrapping_mul(0x0100_0193); };
    for row in t::ALL.iter().flat_map(|x| x.iter()) {
        match *row {
            Def::Wrf(path, a, m, d) => [0, path as u32, a, m, d].into_iter().for_each(&mut word),
            Def::Wm(a, m, d) => [1, a, m, d].into_iter().for_each(&mut word),
            Def::Ws(a, m) => [2, a, m].into_iter().for_each(&mut word),
            Def::Wc(a, m) => [3, a, m].into_iter().for_each(&mut word),
            Def::Delay(d) => [4, d].into_iter().for_each(&mut word),
        }
    }
    assert_eq!(h, t::FNV);
    // The six tables the init calibrations walk, row for row (rtw8852c_rfk_table.c).
    assert_eq!(t::DRCK_DEFS, [Def::Wm(0xc0c4, 1 << 6, 0), Def::Wm(0xc094, 1 << 9, 1), Def::Delay(1), Def::Wm(0xc094, 1 << 9, 0)]);
    assert_eq!(t::DACK_RESET_DEFS_A, [Def::Wm(0xc000, 1 << 17, 0), Def::Wm(0xc000, 1 << 17, 1)]);
    assert_eq!(t::DACK_RESET_DEFS_B, [Def::Wm(0xc100, 1 << 17, 0), Def::Wm(0xc100, 1 << 17, 1)]);
    assert_eq!(t::DACK_DEFS_S0, [Def::Wm(0x12b8, 1 << 30, 1), Def::Wm(0x030c, 1 << 28, 1), Def::Wm(0x032c, 1 << 31, 0),
        Def::Wm(0xc004, 0xfff0_0000, 0x30), Def::Wm(0xc024, 0xfff0_0000, 0x30)]);
    assert_eq!(t::DACK_DEFS_S1, [Def::Wm(0x32b8, 1 << 30, 1), Def::Wm(0x030c, 1 << 28, 1), Def::Wm(0x032c, 1 << 31, 0),
        Def::Wm(0xc104, 0xfff0_0000, 0x30), Def::Wm(0xc124, 0xfff0_0000, 0x30)]);
    assert_eq!(t::DACK_RELOAD_DEFS, [Def::Wm(0xc004, 1 << 17, 1), Def::Wm(0xc024, 1 << 17, 1), Def::Wm(0xc104, 1 << 17, 1),
        Def::Wm(0xc124, 1 << 17, 1)]);
    // The other kinds the source has.
    assert_eq!(t::IQK_AFEBB_RESTORE_DEFS_A.last(), Some(&Def::Wrf(RfPath::A, 0x10005, 0x1, 0x1)));
    assert_eq!(t::IQK_AFEBB_RESTORE_DEFS_B.last(), Some(&Def::Wrf(RfPath::B, 0x10005, 0x1, 0x1)));
}

#[test]
fn calibrations_run_in_linux_order_and_complete() {
    let mut c = chip();
    let mut f = Rfk::new([0x22, 0x30]);
    // rtw8852c_rfk_init's first lines touch no register: TSSI mode off,
    // lck_init keeps the thermal averages, dpk_init enables DPK.
    assert_eq!((f.state.is_tssi_mode, f.state.lck_thermal, f.state.dpk_enable, f.state.dpk_reload_en),
        ([false; 2], [0x22, 0x30], true, false));
    assert_eq!((f.cal(), f.done(), c.writes.len()), (Cal::Rck, false, 0));
    let r = run(&mut f, &mut c);
    assert!(f.done());
    assert_eq!((f.cal(), f.current()), (Cal::Done, None));
    assert_eq!(f.advance(&mut c, r.now), RfkStep::Done, "asking again changes nothing");
    assert_eq!(r.names, vec![
        "rck: save rf 0x05", "rck: trigger and wait", "rck: write code, restore",
        "rck: save rf 0x05", "rck: trigger and wait", "rck: write code, restore",
        "dack: drck", "dack: adc dc calibration",
        "dack: dac calibration", "dack: read back", "dack: reload",
        "dack: dac calibration", "dack: read back", "dack: reload", "dack: restore rf",
        "rx dck: save rf 0x05", "rx dck: toggle and wait", "rx dck: recovery", "rx dck: restore rf",
        "rx dck: save rf 0x05", "rx dck: toggle and wait", "rx dck: recovery", "rx dck: restore rf",
    ]);
    // rtw8852c_rck, rtw8852c_dack, rtw8852c_rx_dck by their first writes.
    let rf_write = |addr: u32| c.rf_log.iter().position(|op| !op.0 && op.2 as u32 == addr).unwrap();
    assert!(rf_write(k::RR_RCKC) < rf_write(k::RR_MODOPT) && rf_write(k::RR_MODOPT) < rf_write(k::RR_DCK));
    // No timeout, nothing dropped, every result kept.
    let s = &f.state;
    assert_eq!((s.rck_timeout, s.dack.drck_timeout, s.dack.addck_timeout, s.dack.msbk_timeout, s.rx_dck_timeout, s.rf_busy_timeouts),
        ([false; 2], false, [false; 2], [false; 2], [false; 2], 0));
    assert_eq!(s.rck, [0x15, 0x0a]);
    assert!(s.dack.done);
    assert_eq!(s.dack.cnt, 1);
    assert_eq!(s.rx_dck_thermal, [0x22, 0x30]);
    // The RF registers the calibrations borrow are back.
    assert_eq!([c.rf[0][0x05], c.rf[1][0x05]], [0x12345, 0x54321]);
    // (RR_MOD keeps the RX mode, the LO select 0 and the last gain entry of the RX DCK.)
    assert_eq!(c.rf[0][0x00], 0x30000 | 0x1d << 10 | 0x3a9);
    println!("[gate.wifi.rtw.rfk] rfk init ok rf_ops={} writes={} us={} (rck {} dack {} rx_dck {})",
        c.rf_log.len(), c.writes.len(), r.now, r.spent[0], r.spent[1], r.spent[2]);
}

#[test]
fn rck_follows_linux() {
    let mut c = chip();
    let mut f = Rfk::new([0; 2]);
    let r = run(&mut f, &mut c);
    // rtw8852c_rck: path A, then path B; one poll each on a chip that answers.
    let mut want = rck_ops(0, 0x12345, 1, 0x15);
    want.extend(rck_ops(1, 0x54321, 1, 0x0a));
    assert_eq!(rf_ops(&c, 0)[..r.rf_at[0]], want[..]);
    // The code (RF 0x1b bits 14:10) is written back as the whole register.
    assert_eq!(c.swsi.iter().filter(|x| x.1 == 0x1b).map(|x| (x.0, x.2)).collect::<Vec<_>>(),
        vec![(0, 0x240), (0, 0x15), (1, 0x240), (1, 0x0a)]);
    assert_eq!(f.state.rck, [0x15, 0x0a]);
    assert_eq!(f.state.rck_timeout, [false; 2]);
}

#[test]
fn rck_that_never_reports_done_is_polled_like_linux_then_passed() {
    let mut c = chip();
    c.rck_code = None;
    let mut f = Rfk::new([0; 2]);
    let r = run(&mut f, &mut c);
    // read_poll_timeout_atomic(.., 2, 20, ..): 11 reads of RF 0x1c, 10 waits of 2 us.
    assert_eq!(rfk::poll_tries(rfk::RCK_POLL_US.0, rfk::RCK_POLL_US.1), 11);
    // No code came: the field reads 0 (of the trigger word 0x240) and 0 is written back.
    let mut want = rck_ops(0, 0x12345, 11, 0);
    want.extend(rck_ops(1, 0x54321, 11, 0));
    assert_eq!(rf_ops(&c, 0)[..r.rf_at[0]], want[..]);
    assert_eq!(f.state.rck_timeout, [true; 2], "flagged (Linux logs it)");
    assert_eq!(f.state.rck, [0, 0]);
    // The other calibrations still ran.
    assert!(f.state.dack.done && f.done());
    assert_eq!([c.rf[0][0x05], c.rf[1][0x05]], [0x12345, 0x54321]);
}

#[test]
fn dack_follows_linux() {
    let mut c = chip();
    let mut f = Rfk::new([0; 2]);
    let r = run(&mut f, &mut c);
    let s = &f.state.dack;

    // _dac_cal's RF side: RR_MOD of both paths saved; reset bits off and
    // the calibration mode; RF 0x01 cleared before the DAC part; RR_MOD
    // restored and the reset bits back on.
    assert_eq!(rf_ops(&c, r.rf_at[0])[..r.rf_at[1] - r.rf_at[0]], [
        rd(0, 0x00), rd(1, 0x00),
        w(0, 0x05, 0x1, 0), w(1, 0x05, 0x1, 0), w(0, 0x00, 0xfffff, 0x337e1), w(1, 0x00, 0xfffff, 0x337e1),
        w(0, 0x01, 0xfffff, 0), w(1, 0x01, 0xfffff, 0),
        w(0, 0x00, 0xfffff, 0x30000 | 0x3ab), w(1, 0x00, 0xfffff, 0x30000 | 0x1cd), w(0, 0x05, 0x1, 1), w(1, 0x05, 0x1, 1),
    ]);

    // The BB side, every write in order (register only; values below).
    let bb = bb_writes(&c);
    let mut want: Vec<u32> = vec![
        // _drck: start; the table (stop, latch pulse); idle off; the code.
        0xc0c4, 0xc0c4, 0xc094, 0xc094, 0xc0c4, 0xc0c4,
        // _addck S0 then S1: reset on, enable on/off, start, reset off.
        0xc0f4, 0xc0f4, 0xc0f4, 0xc0f4, 0xc0f4, 0xc1f4, 0xc1f4, 0xc1f4, 0xc1f4, 0xc1f4,
        // _addck_backup: start field cleared; _addck_reload: I, Q, select.
        0xc0f4, 0xc1f4, 0xc0f8, 0xc0f8, 0xc0f8, 0xc1f8, 0xc1f8, 0xc1f8,
    ];
    for (ck, dbg, base, reload) in [(0x12a0u32, 0x12b8u32, 0xc000u32, 0xc200u32), (0x32a0, 0x32b8, 0xc100, 0xc228)] {
        // rtw8852c_txck_force(path, true, DAC_160M): off, value, on.
        want.extend([ck, ck, ck]);
        // rtw8852c_dack_defs_s0/_s1, the reset pulse, start, stop, clock force off, debug on.
        want.extend([dbg, 0x030c, 0x032c, base + 0x04, base + 0x24, base, base, base + 0x04, base + 0x04, ck, dbg]);
        // _dack_backup: 16 x (select I entry, select Q entry).
        for _ in 0..16 { want.extend([base, base + 0x20]); }
        // _dack_reload: per I/Q index the reload table, four MSBK words, bias/DC word, its bit 0.
        for index in 0..2 {
            let a = reload + 0x14 * index;
            want.extend([0xc004, 0xc024, 0xc104, 0xc124, a, a + 4, a + 8, a + 12, a + 16, a + 16]);
        }
        want.push(dbg);
    }
    assert_eq!(bb.iter().map(|x| x.0).collect::<Vec<_>>(), want);

    // Values. DRCK: the code read from 0xc0c8 bits 19:15 into bits 4:0, idle (bit 9) and enable (bit 6) off.
    assert_eq!(c.reg(CR_BASE + 0xc0c4), 0x15);
    assert_eq!(bb[0], (0xc0c4, 1 << 6));
    // ADDCK: results kept, and reloaded I into 27:18, Q into 17:8, select 3.
    assert_eq!(s.addck_d, [[0x155, 0x0ab], [0x2aa, 0x155]]);
    assert_eq!(c.reg(CR_BASE + 0xc0f8), 0x155 << 18 | 0x0ab << 8 | 3 << 28);
    assert_eq!(c.reg(CR_BASE + 0xc1f8), 0x2aa << 18 | 0x155 << 8 | 3 << 28);
    assert_eq!([c.reg(CR_BASE + 0xc0f4), c.reg(CR_BASE + 0xc1f4)], [0, 0], "reset, enable and start all back to 0");
    // The start field goes to 1 between the enable pulse and the poll.
    assert_eq!(bb[6..11].iter().map(|x| x.1).collect::<Vec<_>>(), vec![1 << 2, 1 << 2 | 1 << 4, 1 << 2, 1 << 2 | 1 << 8, 1 << 8]);
    // The TX clock: forced to 160M (3) during the DAC calibration, released after.
    let ck: Vec<u32> = bb.iter().filter(|x| x.0 == 0x12a0).map(|x| x.1).collect();
    assert_eq!(ck, vec![0, 3 << 12, 3 << 12 | 1 << 15, 3 << 12]);
    let ck: Vec<u32> = bb.iter().filter(|x| x.0 == 0x32a0).map(|x| x.1).collect();
    assert_eq!(ck, vec![0, 3 << 12, 3 << 12 | 1 << 15, 3 << 12]);
    // MSBK, bias and DC values as the chip reported them.
    for p in 0..2 { for iq in 0..2 { for i in 0..16 { assert_eq!(s.msbk_d[p][iq][i], SimChip::msbk(p, iq, i)); } } }
    assert_eq!(s.biask_d, [[0x101, 0x111], [0x102, 0x112]]);
    assert_eq!(s.dadck_d, [[0x61, 0x71], [0x62, 0x72]]);
    // The reload words: entries 15..12 first, the lowest entry in the low
    // byte; then bias << 22 | DC << 14, with bit 0 set after the write.
    assert_eq!(c.reg(CR_BASE + 0xc200), 0x1f1e_1d1c);
    assert_eq!(c.reg(CR_BASE + 0xc20c), 0x1312_1110);
    assert_eq!(c.reg(CR_BASE + 0xc214), 0x2f2e_2d2c);
    assert_eq!(c.reg(CR_BASE + 0xc228), 0x3f3e_3d3c);
    assert_eq!(c.reg(CR_BASE + 0xc248), 0x4342_4140);
    assert_eq!(c.reg(CR_BASE + 0xc210), 0x101 << 22 | 0x61 << 14 | 1);
    assert_eq!(c.reg(CR_BASE + 0xc224), 0x111 << 22 | 0x71 << 14 | 1);
    assert_eq!(c.reg(CR_BASE + 0xc238), 0x102 << 22 | 0x62 << 14 | 1);
    assert_eq!(c.reg(CR_BASE + 0xc24c), 0x112 << 22 | 0x72 << 14 | 1);
    let bias: Vec<u32> = bb.iter().filter(|x| x.0 == 0xc210).map(|x| x.1).collect();
    assert_eq!(bias, vec![0x101 << 22 | 0x61 << 14, 0x101 << 22 | 0x61 << 14 | 1]);
    // Debug mode off again on both paths; start bits off.
    assert_eq!([c.reg(CR_BASE + 0x12b8) >> 30 & 1, c.reg(CR_BASE + 0x32b8) >> 30 & 1], [0, 0]);
    assert_eq!([c.reg(CR_BASE + 0xc004) & 1, c.reg(CR_BASE + 0xc104) & 1], [0, 0]);
    assert_eq!(c.reg(CR_BASE + 0xc004) >> 20, 0x30);
    assert!(s.done);
    assert_eq!(s.cnt, 1);
    // DRCK's table waits 1 us, each ADDCK 1 us before its start.
    assert!(r.spent[1] >= 3);
}

#[test]
fn dack_that_never_reports_done_is_polled_like_linux_then_passed() {
    // Nothing answers: DRCK, both ADDCK and both DAC calibrations time out.
    let mut c = chip();
    for reg in [0xc0c8, 0xc0fc, 0xc1fc, 0xc040, 0xc140] { c.regs.insert(CR_BASE + reg, 0); }
    let mut f = Rfk::new([0; 2]);
    let r = run(&mut f, &mut c);
    let s = &f.state.dack;
    assert_eq!((s.drck_timeout, s.addck_timeout, s.msbk_timeout), (true, [true; 2], [true; 2]));
    // read_poll_timeout_atomic(.., 1, 10000, ..) five times: 9991 waits of 1 us each.
    let waits = (rfk::poll_tries(1, 10_000) - 1) as u64;
    assert_eq!(waits, 9991);
    assert!(r.spent[1] >= 5 * waits && r.spent[1] < 5 * waits + 200, "dack waited {} us", r.spent[1]);
    assert_eq!(r.names.iter().filter(|n| n.starts_with("dack")).count(), 9, "every phase still ran");
    // As in Linux the sequence goes on with what the registers hold: DRCK code 0, ADDCK results 0.
    assert_eq!(c.reg(CR_BASE + 0xc0c4) & 0x1f, 0);
    assert_eq!(s.addck_d, [[0, 0], [0, 0]]);
    assert_eq!(c.reg(CR_BASE + 0xc0f8), 3 << 28);
    assert!(s.done && f.done());
    assert_eq!(s.cnt, 1);

    // One flag clear is enough to hold a path back: path A's fourth, path B fine.
    let mut c = chip();
    c.regs.insert(CR_BASE + 0xc080, 0);
    let mut f = Rfk::new([0; 2]);
    let r = run(&mut f, &mut c);
    assert_eq!((f.state.dack.drck_timeout, f.state.dack.addck_timeout, f.state.dack.msbk_timeout), (false, [false; 2], [true, false]));
    assert!(r.spent[1] >= waits && r.spent[1] < waits + 200);
}

/// _rx_dck of one path up to the recovery: save RF 0x05, reset bit off, RX
/// mode, LO select 0, clear, toggle (low, high, `polls` reads of done,
/// low), the check bit read.
fn rx_dck_head(p: u8, polls: usize) -> Vec<RfOp> {
    let mut v = vec![rd(p, 0x05), w(p, 0x05, 0x1, 0), w(p, 0x00, 0xf0000, 0x3), w(p, 0x00, 0x2, 0), w(p, 0x93, 0xf, 0)];
    v.extend(rx_dck_toggle(p, polls));
    v.push(rd(p, 0x95));
    v
}

fn rx_dck_toggle(p: u8, polls: usize) -> Vec<RfOp> {
    let mut v = vec![w(p, 0x92, 0x1, 0), w(p, 0x92, 0x1, 1)];
    v.extend(std::iter::repeat(rd(p, 0x93)).take(polls));
    v.push(w(p, 0x92, 0x1, 0));
    v
}

/// Reading one gain entry: select it in RF 0x00 bits 14:10, read I and Q.
fn gain(p: u8, entry: u32) -> Vec<RfOp> { vec![w(p, 0x00, 0x7c00, entry), rd(p, 0x92), rd(p, 0x93)] }

/// _rx_dck_value_rewrite.
fn rewrite(p: u8, entry: u32, word: u32) -> Vec<RfOp> {
    vec![w(p, 0xec, 1 << 19, 1), w(p, 0xf0, 1 << 16, 1), w(p, 0x92, 0x2, 1), w(p, 0x33, 0xff, entry),
        w(p, 0x3f, 0xfffff, word), w(p, 0x3f, 0xfffff, word), w(p, 0x92, 0x2, 0), w(p, 0xf0, 1 << 16, 0), w(p, 0xec, 1 << 19, 0)]
}

#[test]
fn rx_dck_follows_linux() {
    let mut c = chip();
    // Path A: the check bit (RF 0x95 bit 3) is clear, so one toggle. Its
    // table: base entries 0x0/0x1 at (40, 40) / (42, 42); entry 0xc close
    // to its base; entry 0xd with I 18 away. The second pair reads all 0.
    c.rx_dck_tia.insert((0, 0x0), (40, 40));
    c.rx_dck_tia.insert((0, 0x1), (42, 42));
    c.rx_dck_tia.insert((0, 0xc), (41, 45));
    c.rx_dck_tia.insert((0, 0xd), (60, 43));
    // Path B: check bit set and result code 3 (RF 0x92 bits 7:5), so the
    // code goes into the IDAC field and it toggles again. Entry 0x1c has Q
    // 11 away and I exactly 10 away; entry 0x1d has both far off.
    c.rf[1][0x95] = 1 << 3;
    c.rf[1][0x92] = 3 << 5;
    c.rx_dck_tia.insert((1, 0x10), (20, 30));
    c.rx_dck_tia.insert((1, 0x11), (22, 32));
    c.rx_dck_tia.insert((1, 0x1c), (30, 41));
    c.rx_dck_tia.insert((1, 0x1d), (100, 2));
    let mut f = Rfk::new([0x22, 0x30]);
    let r = run(&mut f, &mut c);

    let mut want = rx_dck_head(0, 1);
    // _rx_dck_recover, pair 0: base even, base odd, even (passes), odd (I replaced by the base's).
    want.extend([gain(0, 0x0), gain(0, 0x1), gain(0, 0xc), gain(0, 0xd)].concat());
    want.extend(rewrite(0, 0xd, (43 >> 1) << 6 | 42 >> 1));
    // Pair 1: all the same, nothing rewritten.
    want.extend([gain(0, 0x10), gain(0, 0x11), gain(0, 0x1c), gain(0, 0x1d)].concat());
    want.push(w(0, 0x05, 0xfffff, 0x12345));

    want.extend(rx_dck_head(1, 1));
    // _set_rx_dck: result code read, into IDAC (RF 0x8f bits 11:9), toggle, IDAC back to 1.
    want.push(rd(1, 0x92));
    want.push(w(1, 0x8f, 0x7 << 9, 3));
    want.extend(rx_dck_toggle(1, 1));
    want.push(w(1, 0x8f, 0x7 << 9, 1));
    want.extend([gain(1, 0x0), gain(1, 0x1), gain(1, 0xc), gain(1, 0xd)].concat());
    want.extend([gain(1, 0x10), gain(1, 0x11), gain(1, 0x1c)].concat());
    // I is exactly 10 away: kept; Q 11 away: the base's.
    want.extend(rewrite(1, 0x1c, (30 >> 1) << 6 | 30 >> 1));
    want.extend(gain(1, 0x1d));
    want.extend(rewrite(1, 0x1d, (32 >> 1) << 6 | 22 >> 1));
    want.push(w(1, 0x05, 0xfffff, 0x54321));
    assert_eq!(rf_ops(&c, r.rf_at[1]), want);

    assert_eq!(f.state.rx_dck_rewrites, 3);
    assert_eq!(f.state.rx_dck_timeout, [false; 2]);
    assert_eq!(f.state.rx_dck_thermal, [0x22, 0x30], "the thermal average at the calibration");
    assert_eq!(c.rf[1][0x8f] >> 9 & 7, 1);
    // No BB register is written by the RX DCK (TSSI mode is off).
    assert_eq!(bb_writes(&c).len(), c.writes[..r.writes_at[1]].iter().filter(|x| x.0 >= CR_BASE + 0x1000 || matches!(x.0 - CR_BASE, 0x030c | 0x032c)).count());
}

#[test]
fn rx_dck_that_never_reports_done_is_polled_like_linux_then_passed() {
    let mut c = chip();
    c.rx_dck_ok = false;
    let mut f = Rfk::new([0; 2]);
    let r = run(&mut f, &mut c);
    // read_poll_timeout_atomic(.., 2, 2000, ..): 1001 reads of RF 0x93 per path.
    let polls = rfk::poll_tries(rfk::RX_DCK_POLL_US.0, rfk::RX_DCK_POLL_US.1) as usize;
    assert_eq!(polls, 1001);
    let ops = rf_ops(&c, r.rf_at[1]);
    let head = rx_dck_head(0, polls);
    assert_eq!(ops[..head.len()], head[..]);
    assert_eq!(ops.iter().filter(|op| *op == &rd(0, 0x93)).count(), polls + 8, "the poll, then the recovery's eight Q reads");
    assert_eq!(f.state.rx_dck_timeout, [true; 2], "flagged (Linux warns)");
    assert!(r.spent[2] >= 2 * 1000 * 2, "1000 waits of 2 us per path");
    // The trigger is taken down again and the recovery still runs.
    assert_eq!([c.rf[0][0x92] & 1, c.rf[1][0x92] & 1], [0, 0]);
    assert_eq!(*ops.last().unwrap(), w(1, 0x05, 0xfffff, 0x54321));
    assert!(f.done());
}
