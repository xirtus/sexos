// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! BB/RF parameter tables: the headline and condition walker on small
//! synthetic tables, and the real RTL8852C tables applied to the simulated
//! chip, checked against expectations computed here from the table data by a
//! separate block-structured reading (not the driver's walker).
mod sim;
use sex_wifi_rtw::fw::Container;
use sex_wifi_rtw::phy::{
    self, select_headline, Apply, BbGain, Cfg, Next, Nctl, Outcome, PhyInit, PhyStep, RfPath, Stage, Store, Table,
    Tables, Walker, CR_BASE,
};
use sex_wifi_rtw::seq::Progress;
use sex_wifi_rtw::tables_8852c as t;
use sim::SimChip;

const IF: u32 = 0x8000_0000;
const ELIF: u32 = 0x9000_0000;
const ELSE: u32 = 0xa000_0000;
const END: u32 = 0xb000_0000;
const CHECK: u32 = 0x4000_0000;
const fn head(rfe: u32, cv: u32) -> u32 { 0xf000_0000 | rfe << 16 | cv }

fn walk(rows: &[(u32, u32)], rfe: u8, cv: u8) -> (Vec<u32>, Option<usize>) {
    let table = Table::Rows(rows);
    let mut w = Walker::new(table, rfe, cv).expect("package");
    let mut got = Vec::new();
    loop {
        match w.next(table) {
            Next::Row(_, a, _) => got.push(a),
            Next::End => return (got, None),
            Next::Abort(i) => return (got, Some(i)),
        }
    }
}

// ---- headline selection --------------------------------------------------

#[test]
fn headline_prefers_exact_then_any_cut_then_highest_cut() {
    let rows = [(head(1, 0), 0), (head(1, 0xff), 0), (head(2, 1), 0), (head(2, 3), 0), (head(0xff, 0), 0), (head(0xff, 2), 0), (0x10, 0)];
    let t = Table::Rows(&rows);
    assert_eq!(select_headline(t, 1, 0), Some((6, 0)), "rfe and cut exact");
    assert_eq!(select_headline(t, 1, 5), Some((6, 1)), "rfe, cut don't-care");
    assert_eq!(select_headline(t, 2, 2), Some((6, 3)), "rfe matches, highest cut listed (3, not 1)");
    assert_eq!(select_headline(t, 9, 0), Some((6, 5)), "rfe don't-care, highest cut");
    assert_eq!(select_headline(t, 2, 1), Some((6, 2)), "exact beats highest");
}

#[test]
fn headline_mismatch_skips_the_table() {
    let rows = [(head(1, 0), 0), (head(2, 0), 0), (0x10, 0x55)];
    assert_eq!(select_headline(Table::Rows(&rows), 3, 0), None);
    let mut chip = SimChip::new();
    let mut store = Store::new();
    let mut a = Apply::new(Table::Rows(&rows), Cfg::Bb, 3, 0);
    assert_eq!(a.advance(&mut chip, &mut store, 0), Progress::Done);
    assert_eq!(a.outcome, Outcome::NoPackage);
    assert!(chip.writes.is_empty());
}

#[test]
fn headline_with_package_bits_never_matches_exactly() {
    // A package byte other than 0 keeps a headline out of the exact and
    // don't-care-cut cases; it can still win as "highest cut".
    let rows = [(head(1, 0) | 0x0100, 0), (head(1, 0xff) | 0x0100, 0)];
    assert_eq!(select_headline(Table::Rows(&rows), 1, 0), Some((2, 1)));
}

#[test]
fn table_without_headline_applies_everything() {
    let rows = [(0x10, 1), (0x14, 2), (0x18, 3)];
    assert_eq!(select_headline(Table::Rows(&rows), 7, 7), Some((0, 0)));
    assert_eq!(walk(&rows, 7, 7), (vec![0x10, 0x14, 0x18], None));
}

// ---- condition walker ----------------------------------------------------

fn branchy() -> Vec<(u32, u32)> {
    vec![
        (head(1, 0), 0), (head(2, 0), 0), (head(3, 0), 0),
        (0x100, 0),                       // plain: always
        (IF | 0x01_0000, 0), (CHECK, 0), (0x104, 0),
        (ELIF | 0x02_0000, 0), (CHECK, 0), (0x108, 0),
        (ELSE, 0), (0x10c, 0),            // never applied
        (END, 0),
        (0x110, 0),                       // plain again
        (IF | 0x02_0000, 0), (CHECK, 0), (0x114, 0),
        (ELIF | 0x02_0000, 0), (CHECK, 0), (0x118, 0), // same target again: first wins
        (END, 0),
        (0xf000_0120, 0),                 // a 0xf row in the body is just a row
    ]
}

#[test]
fn walker_takes_the_matching_branch() {
    assert_eq!(walk(&branchy(), 1, 0), (vec![0x100, 0x104, 0x110, 0xf000_0120], None));
    assert_eq!(walk(&branchy(), 2, 0), (vec![0x100, 0x108, 0x110, 0x114, 0xf000_0120], None));
}

#[test]
fn walker_aborts_at_else_without_a_match() {
    // Package 3 matches neither branch: the ELSE stops the table and the
    // rows after it (even plain ones) are never loaded.
    assert_eq!(walk(&branchy(), 3, 0), (vec![0x100], Some(10)));
    let mut chip = SimChip::new();
    let mut store = Store::new();
    let rows = branchy();
    let mut a = Apply::new(Table::Rows(&rows), Cfg::Bb, 3, 0);
    assert_eq!(a.advance(&mut chip, &mut store, 0), Progress::Done);
    assert_eq!(a.outcome, Outcome::Aborted { row: 10 });
    assert_eq!(chip.writes, vec![(CR_BASE + 0x100, 0, 4)]);
}

#[test]
fn walker_block_without_else_skips_quietly() {
    let rows = [(head(1, 0), 0), (head(2, 0), 0), (IF | 0x01_0000, 0), (CHECK, 0), (0x104, 0), (END, 0), (0x108, 0)];
    assert_eq!(walk(&rows, 2, 0), (vec![0x108], None));
}

#[test]
fn walker_has_no_nesting() {
    // An inner IF only replaces the target; its END reopens everything,
    // including the rest of the outer (unmatched) branch.
    let rows = [
        (head(1, 0), 0), (head(2, 0), 0),
        (IF | 0x02_0000, 0), (CHECK, 0), (0x104, 0),
        (IF | 0x01_0000, 0), (CHECK, 0), (0x108, 0), (END, 0),
        (0x10c, 0),
        (END, 0),
    ];
    assert_eq!(walk(&rows, 1, 0), (vec![0x108, 0x10c], None));
    // Package 2: the outer branch opens, the inner CHECK sees it already
    // found and closes, the inner END reopens.
    assert_eq!(walk(&rows, 2, 0), (vec![0x104, 0x10c], None));
}

#[test]
fn walker_rows_between_if_and_check_follow_the_previous_state() {
    let rows = [(head(1, 0), 0), (IF | 0x02_0000, 0), (0x100, 0), (CHECK, 0), (0x104, 0), (END, 0)];
    assert_eq!(walk(&rows, 1, 0), (vec![0x100], None));
}

// ---- row interpretation --------------------------------------------------

fn run(a: &mut Apply<'_>, chip: &mut SimChip, store: &mut Store) -> (u64, Vec<u32>) {
    let (mut now, mut waits) = (0u64, Vec::new());
    for _ in 0..1_000_000 {
        match a.advance(chip, store, now) {
            Progress::Done => return (now, waits),
            Progress::More { wait_us } => { if wait_us > 1 { waits.push(wait_us); } now += wait_us.max(1) as u64; }
        }
    }
    panic!("never finished");
}

#[test]
fn bb_delay_rows_and_bypass() {
    let rows = [(0xfe, 0), (0xfd, 0), (0xfc, 0), (0xfb, 0), (0xfa, 0), (0xf9, 0), (0x200, phy::BYPASS_CR_DATA), (0x204, 7)];
    let mut chip = SimChip::new();
    let mut store = Store::new();
    let mut a = Apply::new(Table::Rows(&rows), Cfg::Bb, 0, 0);
    let (_, waits) = run(&mut a, &mut chip, &mut store);
    assert_eq!(waits, vec![50_000, 5_000, 1_000, 50, 5]);
    assert_eq!(a.delay_us, 56_056);
    assert_eq!(chip.writes, vec![(CR_BASE + 0x204, 7, 4)], "bypass row skipped, delays not written");
    assert_eq!(a.outcome, Outcome::Complete);
}

#[test]
fn rf_rows_direct_swsi_delay_and_firmware_copy() {
    let rows = [
        (0x1_0018, 0x0001_1124), // direct (ADSEL)
        (0x0ef, 0x0008_0000),    // SWSI, below 0x100: not kept for the firmware
        (0xfe, 0x63),            // 50 ms
        (0xfd, 0x5),             // only 0xfe is a delay on this path: an RF write
        (0x1_00ee, 0xfff0_0001), // direct; data is masked to 20 bits on the bus only
    ];
    let mut chip = SimChip::new();
    chip.regs.insert(CR_BASE + 0xf000 + 0x18 * 4, 0xabc0_0000);
    let mut store = Store::new();
    let mut a = Apply::new(Table::Rows(&rows), Cfg::Rf(RfPath::B), 0, 0);
    let (_, waits) = run(&mut a, &mut chip, &mut store);
    assert_eq!(waits, vec![50_000]);
    assert_eq!(chip.reg(CR_BASE + 0xf000 + 0x18 * 4), 0xabc1_1124, "read-modify-write of bits 19:0");
    assert_eq!(chip.reg(CR_BASE + 0xf000 + 0xee * 4), 0x0000_0001);
    assert_eq!(chip.swsi, vec![(1, 0xef, 0x8_0000), (1, 0xfd, 0x5)]);
    assert_eq!(&store.rf_words[..store.rf_count], &[0x0180_0000 | 0x0001_1124, 0x0ee0_0000 | 0xfff0_0001]);
    assert_eq!(a.writes, 4);
}

#[test]
fn swsi_busy_is_waited_out_and_a_stuck_swsi_drops_rows() {
    let rows = [(0x033, 1), (0x03e, 2), (0x13f, 3)];
    let mut chip = SimChip::new();
    chip.swsi_busy_reads = 3;
    let mut store = Store::new();
    let mut a = Apply::new(Table::Rows(&rows), Cfg::Rf(RfPath::A), 0, 0);
    run(&mut a, &mut chip, &mut store);
    assert_eq!(chip.swsi, vec![(0, 0x33, 1), (0, 0x3e, 2), (0, 0x3f, 3)]);
    assert_eq!(a.swsi_timeouts, 0);

    let mut chip = SimChip::new();
    chip.busy.insert(CR_BASE + phy::SWSI_STATUS, phy::SWSI_W_BUSY);
    let mut store = Store::new();
    let mut a = Apply::new(Table::Rows(&rows), Cfg::Rf(RfPath::A), 0, 0);
    let (now, _) = run(&mut a, &mut chip, &mut store);
    assert!(chip.swsi.is_empty());
    assert_eq!(a.swsi_timeouts, 3, "each row waits 30 us, then Linux moves on");
    assert!(now >= 90);
    assert_eq!(store.rf_count, 1, "the row is still kept for the firmware");
    assert_eq!(a.outcome, Outcome::Complete);
}

#[test]
fn rf_store_caps_at_three_pages() {
    let rows: Vec<(u32, u32)> = (0..1600u32).map(|i| (0x1_0100 | (i & 0xff), i)).collect();
    let mut chip = SimChip::new();
    let mut store = Store::new();
    let mut a = Apply::new(Table::Rows(&rows), Cfg::Rf(RfPath::A), 0, 0);
    run(&mut a, &mut chip, &mut store);
    assert_eq!(store.rf_count, 1500);
    assert_eq!(store.rf_dropped, 100);
    let pages: Vec<(u8, usize)> = store.rf_pages().map(|(p, w)| (p, w.len())).collect();
    assert_eq!(pages, vec![(0, 500), (1, 500), (2, 500)]);
}

#[test]
fn rf_h2c_packet_layout() {
    let mut out = [0u8; 64];
    let n = phy::rf_reg_h2c_packet(RfPath::B, 2, &[0x0300_0001, 0xdead_beef], 8, &mut out);
    assert_eq!(n, 16);
    let w0 = u32::from_le_bytes(out[0..4].try_into().unwrap());
    let w1 = u32::from_le_bytes(out[4..8].try_into().unwrap());
    assert_eq!(w0, 2 | 9 << 2 | 2 << 8 | 8 << 24, "cat OUTSRC, class RF_REG_B, func page");
    assert_eq!(w1, 16 | 1 << 14, "total length; rec ack (word 1 bit 14) on seq%4==0");
    assert_eq!(&out[8..16], &[1, 0, 0, 3, 0xef, 0xbe, 0xad, 0xde]);
    phy::rf_reg_h2c_packet(RfPath::A, 0, &[], 5, &mut out);
    let w0 = u32::from_le_bytes(out[0..4].try_into().unwrap());
    assert_eq!(w0, 2 | 8 << 2 | 5 << 24);
    assert_eq!(u32::from_le_bytes(out[4..8].try_into().unwrap()), 8, "no ack bits on seq 5");
}

#[test]
fn bb_gain_rows_fill_the_gain_tables() {
    let mut g = BbGain::new();
    let a = |cfg: u32, band: u32, path: u32, kind: u32| cfg << 24 | band << 16 | path << 8 | kind;
    g.apply_row(a(0, 1, 1, 0), 0x0eee_caa6, 1);
    g.apply_row(a(0, 1, 1, 1), 0x006c_4b2c, 1);
    g.apply_row(a(0, 1, 1, 2), 0x0000_5636, 1);
    assert_eq!(g.lna_gain[1][1], [-90, -54, -18, 14, 44, 75, 108]);
    assert_eq!(g.tia_gain[1][1], [0x36, 0x56]);
    g.apply_row(a(1, 2, 0, 0x00), 0xff, 1); // 20 MHz
    g.apply_row(a(1, 2, 0, 0x11), 0x0201, 1); // 40 MHz from subchannel 1
    g.apply_row(a(1, 2, 0, 0x29), 0x0807_0605, 1); // 80 MHz from 9 (2 bytes)
    g.apply_row(a(1, 2, 0, 0x39), 0x0d0c_0b0a, 1); // 160 MHz from 9 (4 bytes)
    g.apply_row(a(1, 2, 0, 0x3d), 0x0f0e, 1); // 160 MHz from 13 (2 bytes)
    assert_eq!(g.rpl_ofst_20[2][0], -1);
    assert_eq!(&g.rpl_ofst_40[2][0][..3], &[0, 1, 2]);
    assert_eq!(&g.rpl_ofst_80[2][0][9..], &[5, 6, 0, 0]);
    assert_eq!(&g.rpl_ofst_160[2][0][9..], &[10, 11, 12, 13, 14, 15]);
    g.apply_row(a(2, 0, 0, 1), 0x0003_0201, 1);
    assert_eq!(&g.lna_gain_bypass[0][0][4..], &[1, 2, 3]);
    g.apply_row(a(3, 7, 1, 3), 0x0403_0201, 1);
    assert_eq!(&g.tia_lna_op1db[7][1][4..], &[1, 2, 3, 4]);
    assert_eq!(g.ignored, 0);
    // Out-of-range band or path: silently skipped. Unknown kinds, delay
    // rows and type 4 on an eFEM board: ignored with a count.
    g.apply_row(a(0, 8, 0, 0), 1, 1);
    g.apply_row(a(0, 0, 2, 0), 1, 1);
    assert_eq!(g.ignored, 0);
    g.apply_row(0xfe, 0, 1);
    g.apply_row(a(0, 0, 0, 3), 0, 1);
    g.apply_row(a(4, 0, 0, 0), 0, 1);
    g.apply_row(a(4, 0, 0, 0), 0, 50);
    g.apply_row(a(5, 0, 0, 0), 0, 1);
    assert_eq!(g.ignored, 4);
}

// ---- the real 8852C tables -----------------------------------------------

/// The rows a package selects, read block by block: split each IF..END
/// block into its branches and take the first branch whose target is the
/// package. Also checks the tables' shape (every IF/ELIF followed by CHECK).
fn expected_rows(rows: &[(u32, u32)], package: u32) -> Vec<(u32, u32)> {
    let body_start = rows.iter().position(|r| r.0 >> 28 != 0xf).unwrap();
    let mut out = Vec::new();
    let mut i = body_start;
    while i < rows.len() {
        let (a, d) = rows[i];
        if a >> 28 == 8 {
            let end = i + rows[i..].iter().position(|r| r.0 >> 28 == 0xb).expect("END");
            let mut branches: Vec<(u32, Vec<(u32, u32)>)> = Vec::new();
            let mut has_else = false;
            for &(ba, bd) in &rows[i..end] {
                match ba >> 28 {
                    8 | 9 => branches.push((ba & 0x0fff_ffff, Vec::new())),
                    4 => assert!(branches.last().unwrap().1.is_empty(), "CHECK right after IF/ELIF"),
                    0xa => { has_else = true; branches.push((u32::MAX, Vec::new())); }
                    _ => branches.last_mut().unwrap().1.push((ba, bd)),
                }
            }
            match branches.iter().find(|b| b.0 == package) {
                Some(b) => out.extend_from_slice(&b.1),
                None if has_else => return out,
                None => {}
            }
            i = end + 1;
            continue;
        }
        assert!(a >> 28 != 4 && a >> 28 != 9 && a >> 28 != 0xa && a >> 28 != 0xb, "stray condition row {i}");
        out.push((a, d));
        i += 1;
    }
    out
}

fn fnv(rows: &[(u32, u32)]) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for &(a, d) in rows {
        for b in a.to_le_bytes().into_iter().chain(d.to_le_bytes()) {
            h ^= b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
    }
    h
}

#[test]
fn generated_tables_match_linux() {
    // Array sizes of rtw8852c_table.c at the pinned commit.
    assert_eq!(t::LINUX_COMMIT, "007722b8211f7b34fdf21b1e6a9c32497633ea29");
    for (rows, n, linux, sum) in [
        (&t::BB[..], t::BB_ROWS, 2061, t::BB_FNV),
        (&t::BB_GAIN[..], t::BB_GAIN_ROWS, 662, t::BB_GAIN_FNV),
        (&t::RADIO_A[..], t::RADIO_A_ROWS, 17604, t::RADIO_A_FNV),
        (&t::RADIO_B[..], t::RADIO_B_ROWS, 15713, t::RADIO_B_FNV),
        (&t::NCTL[..], t::NCTL_ROWS, 1774, t::NCTL_FNV),
    ] {
        assert_eq!(rows.len(), n);
        assert_eq!(n, linux);
        assert_eq!(fnv(rows), sum, "table edited after generation");
    }
    assert_eq!(t::BB[0], (0xf0ff_0000, 0));
    assert_eq!(t::BB[t::BB_ROWS - 1], (0xf8, 0x2022_0610));
    assert_eq!(t::RADIO_A[t::RADIO_A_ROWS - 1], (0xfe, 0x63));
}

/// The 8852C BB table for one board: the first, last and number of writes.
fn bb_case(rfe: u8, cv: u8, package: u32) {
    let exp: Vec<(u32, u32)> = expected_rows(&t::BB, package)
        .into_iter()
        .filter(|r| phy::bb_delay_us(r.0).is_none() && r.1 != phy::BYPASS_CR_DATA)
        .map(|(a, d)| (CR_BASE + a, d))
        .collect();
    let mut chip = SimChip::new();
    let mut store = Store::new();
    let mut a = Apply::new(Table::Rows(&t::BB), Cfg::Bb, rfe, cv);
    run(&mut a, &mut chip, &mut store);
    assert_eq!(a.outcome, Outcome::Complete);
    let got: Vec<(u32, u32)> = chip.writes.iter().map(|w| (w.0, w.1)).collect();
    assert_eq!(got.first(), exp.first());
    assert_eq!(got.last(), exp.last());
    assert_eq!(got.len(), exp.len());
    assert_eq!(got, exp);
    println!("[gate.wifi.rtw.phy] bb rfe={rfe} cv={cv} package={package:#x} writes={}", got.len());
}

#[test]
fn real_bb_table_for_an_ordinary_board() {
    // RFE 1 is not listed in the BB headlines: the "any RFE" package wins.
    assert_eq!(Walker::new(Table::Rows(&t::BB), 1, 1).unwrap().package(), 0x0ff_0000);
    bb_case(1, 1, 0x0ff_0000);
    assert_eq!(expected_rows(&t::BB, 0x0ff_0000)[0], (0x70c, 0x20));
}

#[test]
fn real_bb_table_for_an_efem_board() {
    // RFE 51 has its own headline (cut "any").
    assert_eq!(Walker::new(Table::Rows(&t::BB), 51, 1).unwrap().package(), 0x033_00ff);
    bb_case(51, 1, 0x033_00ff);
    assert_ne!(expected_rows(&t::BB, 0x033_00ff), expected_rows(&t::BB, 0x0ff_0000));
}

fn rf_case(table: &[(u32, u32)], path: RfPath, rfe: u8, cv: u8) {
    let package = Walker::new(Table::Rows(table), rfe, cv).unwrap().package();
    let exp = expected_rows(table, package);
    let delays = exp.iter().filter(|r| r.0 == 0xfe).count();
    let direct: Vec<(u32, u32)> = exp.iter().filter(|r| r.0 != 0xfe && r.0 & 0x1_0000 != 0).copied().collect();
    let serial: Vec<(u8, u8, u32)> =
        exp.iter().filter(|r| r.0 != 0xfe && r.0 & 0x1_0000 == 0).map(|r| (path as u8, r.0 as u8, r.1 & 0xfffff)).collect();
    let kept = exp.iter().filter(|r| r.0 != 0xfe && r.0 >= 0x100).count();
    let base = CR_BASE + [0xe000, 0xf000][path as usize];
    let mut chip = SimChip::new();
    let mut store = Store::new();
    let mut a = Apply::new(Table::Rows(table), Cfg::Rf(path), rfe, cv);
    let (_, waits) = run(&mut a, &mut chip, &mut store);
    assert_eq!(a.outcome, Outcome::Complete);
    assert_eq!(waits.iter().filter(|&&w| w == 50_000).count(), delays);
    assert_eq!(chip.swsi, serial);
    let direct_writes: Vec<(u32, u32)> = chip.writes.iter().filter(|w| w.0 >= base && w.0 < base + 0x400).map(|w| (w.0, w.1)).collect();
    assert_eq!(direct_writes.len(), direct.len());
    let (first, last) = (direct[0], direct[direct.len() - 1]);
    assert_eq!(direct_writes[0], (base + ((first.0 & 0xff) << 2), first.1 & 0xfffff));
    assert_eq!(*direct_writes.last().unwrap(), (base + ((last.0 & 0xff) << 2), last.1 & 0xfffff));
    assert_eq!(store.rf_count, kept.min(1500));
    assert_eq!(store.rf_dropped as usize, kept.saturating_sub(1500));
    assert_eq!(store.rf_words[0], first.0 << 20 | first.1);
    println!("[gate.wifi.rtw.phy] radio {path:?} rfe={rfe} cv={cv} package={package:#x} direct={} swsi={} fw_words={} dropped={}",
        direct.len(), serial.len(), store.rf_count, store.rf_dropped);
}

#[test]
fn real_rf_tables() {
    rf_case(&t::RADIO_A, RfPath::A, 1, 1);
    rf_case(&t::RADIO_B, RfPath::B, 1, 1);
    rf_case(&t::RADIO_A, RfPath::A, 2, 0);
    rf_case(&t::RADIO_B, RfPath::B, 0x33, 2);
}

#[test]
fn real_gain_table() {
    let mut chip = SimChip::new();
    let mut store = Store::new();
    let mut a = Apply::new(Table::Rows(&t::BB_GAIN), Cfg::BbGain, 1, 1);
    run(&mut a, &mut chip, &mut store);
    assert_eq!(a.outcome, Outcome::Complete);
    assert!(chip.writes.is_empty(), "the gain table writes no registers");
    assert_eq!(store.gain.ignored, 0);
    // The last row for 2 GHz path A LNA 0..3 decides those entries.
    let exp = expected_rows(&t::BB_GAIN, 0x0ff_0000);
    let d = exp.iter().rev().find(|r| r.0 == 0).unwrap().1;
    assert_eq!(store.gain.lna_gain[0][0][..4], d.to_le_bytes().map(|b| b as i8));
}

#[test]
fn nctl_table_after_its_poll() {
    let mut chip = SimChip::new();
    let mut store = Store::new();
    let mut n = Nctl::new(Table::Rows(&t::NCTL), 1, 1);
    let mut now = 0;
    while let Progress::More { wait_us } = n.advance(&mut chip, &mut store, now).unwrap() { now += wait_us.max(1) as u64; }
    assert!(!n.poll_timeout);
    assert_eq!(n.outcome(), Outcome::Complete);
    let pre: Vec<u32> = chip.writes.iter().take(6).map(|w| w.0).collect();
    assert_eq!(pre, vec![0x10c60, 0x10c6c, 0x158ac, 0x178ac, 0x18000, 0x18080]);
    let rows = &chip.writes[6..];
    assert_eq!(rows.len(), t::NCTL_ROWS);
    assert_eq!((rows[0].0, rows[0].1), (CR_BASE + t::NCTL[0].0, t::NCTL[0].1));
    let last = t::NCTL[t::NCTL_ROWS - 1];
    assert_eq!((rows[rows.len() - 1].0, rows[rows.len() - 1].1), (CR_BASE + last.0, last.1));

    // A block that never answers: Linux logs after 1 ms and loads the table anyway.
    let mut chip = SimChip::new();
    chip.busy.insert(CR_BASE + phy::NCTL_POLL, 0);
    let mut n = Nctl::new(Table::Rows(&t::NCTL), 1, 1);
    let mut now = 0;
    while let Progress::More { wait_us } = n.advance(&mut chip, &mut store, now).unwrap() { now += wait_us.max(1) as u64; }
    assert!(n.poll_timeout);
    assert!(n.polls > 50);
    assert_eq!(n.outcome(), Outcome::Complete);
}

#[test]
fn phy_init_runs_in_linux_order() {
    let mut chip = SimChip::new();
    let mut store = Store::new();
    let mut p = PhyInit::new(Tables::builtin_8852c(), 1, 1);
    let mut now = 0u64;
    let mut sent = Vec::new();
    let mut marks: Vec<(Stage, usize)> = Vec::new();
    let mut last_stage = p.stage;
    for _ in 0..1_000_000 {
        if p.stage != last_stage { marks.push((p.stage, chip.writes.len())); last_stage = p.stage; }
        let step = p.advance(&mut chip, &mut store, now).unwrap();
        if p.stage != last_stage { marks.push((p.stage, chip.writes.len())); last_stage = p.stage; }
        match step {
            PhyStep::Done => break,
            PhyStep::More { wait_us } => now += wait_us.max(1) as u64,
            PhyStep::SendRfH2c { path } => {
                let mut buf = [0u8; 8 + 2000];
                for (page, words) in store.rf_pages() {
                    let n = phy::rf_reg_h2c_packet(path, page, words, sent.len() as u8, &mut buf);
                    assert!(n <= 2048 - 16, "one page fits a firmware-command buffer");
                    sent.push((path, page, words.len()));
                }
                p.rf_h2c_sent(&mut store);
            }
        }
    }
    assert_eq!(p.stage, Stage::Done);
    assert_eq!(p.report.bb, Outcome::Complete);
    assert_eq!(p.report.bb_gain, Outcome::Complete);
    assert_eq!(p.report.radio, [Outcome::Complete; 2]);
    // Path B's table runs first, then A, each followed by its firmware pages.
    assert!(sent.first().unwrap().0 == RfPath::B && sent.last().unwrap().0 == RfPath::A);
    let stages: Vec<Stage> = marks.iter().map(|m| m.0).collect();
    assert_eq!(stages, vec![Stage::BbGain, Stage::BbReset, Stage::Rf(0), Stage::RfH2c(0), Stage::Rf(1), Stage::RfH2c(1), Stage::Done]);
    // The BB reset follows the BB table's and the TX power unit's writes
    // directly (the gain table writes nothing) and comes before the first
    // RF write.
    let bb_writes = expected_rows(&t::BB, 0x0ff_0000)
        .iter()
        .filter(|r| phy::bb_delay_us(r.0).is_none() && r.1 != phy::BYPASS_CR_DATA)
        .count();
    // rtw8852c_init_txpwr_unit sits between the BB table and the gain table:
    // 59 writes to the MAC's TX power block, first and last as in Linux.
    let unit = &chip.writes[bb_writes..bb_writes + sex_wifi_rtw::dm::INIT_TXPWR_UNIT.len()];
    assert_eq!(unit.len(), 59);
    assert_eq!(unit[0], (0xd248, 0x0776_3333, 4));
    assert_eq!(unit[58].0, 0xd934);
    assert!(unit.iter().all(|w| (0xd200..0xe000).contains(&w.0) && w.2 == 4));
    let bb_writes = bb_writes + unit.len();
    let reset: Vec<(u32, u32)> = chip.writes[bb_writes..bb_writes + 7].iter().map(|w| (w.0, w.1)).collect();
    let trig = 0x7000_0000;
    let want = [(0x11200, trig, trig), (0x13200, trig, trig), (0x10704, 2, 2), (0x10704, 2, 0), (0x11200, trig, 0),
        (0x13200, trig, 0), (0x10704, 2, 2)];
    for (k, (&(a, v), &(wa, mask, bits))) in reset.iter().zip(want.iter()).enumerate() {
        assert_eq!((a, v & mask), (wa, bits), "reset step {k}");
    }
    let next = chip.writes[bb_writes + 7].0;
    assert!((CR_BASE + 0xf000..CR_BASE + 0xf400).contains(&next) || next == CR_BASE + phy::SWSI_DATA, "then path B");
    println!("[gate.wifi.rtw.phy] init writes={} h2c_pages={} elapsed_us={now}", chip.writes.len(), sent.len());
}

// ---- tables carried in the firmware file ---------------------------------

fn container_with_elements(elms: &[(u32, u16, u8, &[(u32, u32)])]) -> Vec<u8> {
    let mut v = vec![0u8; 32];
    v[0] = 0xff;
    v[1] = 1;
    v[16] = 0; v[17] = 1;
    v[20..24].copy_from_slice(&32u32.to_le_bytes());
    v[24..28].copy_from_slice(&40u32.to_le_bytes());
    v.extend_from_slice(&[0xaa; 40]);
    for &(id, aid, idx, rows) in elms {
        while v.len() % 16 != 0 { v.push(0); }
        let size = rows.len() as u32 * 8;
        v.extend_from_slice(&id.to_le_bytes());
        v.extend_from_slice(&size.to_le_bytes());
        v.extend_from_slice(&[1, 2, 3, 4]);
        v.extend_from_slice(&aid.to_le_bytes());
        v.extend_from_slice(&[0; 10]);
        v.extend_from_slice(&[idx, 0, 0, 0, 0, 0, 0, 0]);
        for &(a, d) in rows { v.extend_from_slice(&a.to_le_bytes()); v.extend_from_slice(&d.to_le_bytes()); }
    }
    v
}

#[test]
fn firmware_elements_override_builtin_tables() {
    let bb1: &[(u32, u32)] = &[(0x10, 1)];
    let bb2: &[(u32, u32)] = &[(0x20, 2)];
    let ra: &[(u32, u32)] = &[(0x1_0000, 3), (0x33, 4)];
    let other: &[(u32, u32)] = &[(0x30, 5)];
    let file = container_with_elements(&[
        (2, 0x55, 0, other), // another variant: skipped
        (2, 0, 0, bb1),
        (2, 0, 0, bb2),      // second BB element: ignored
        (4, 0, 1, ra),       // radio A goes to path-loop slot 1
        (9, 0, 0, other),    // not a table
    ]);
    let c = Container::parse(&file).unwrap();
    assert_eq!(c.elements().count(), 5);
    let tb = Tables::with_firmware(&c, 0);
    assert_eq!(tb.from_firmware, [true, false, false, true, false]);
    assert_eq!((tb.bb.len(), tb.bb.row(0)), (1, (0x10, 1)));
    assert_eq!(tb.radio[1].1, RfPath::A);
    assert_eq!(tb.radio[1].0.row(1), (0x33, 4));
    assert_eq!(tb.radio[0].0.len(), t::RADIO_B_ROWS, "slot 0 stays the built-in radio B");
    assert_eq!(tb.radio[0].1, RfPath::B);
    // A legacy (bare image) file has no elements.
    assert_eq!(Container::parse(&[1, 2, 3]).unwrap().elements().count(), 0);
}

#[test]
fn real_firmware_tables_equal_the_builtin_ones() {
    let Ok(dir) = std::env::var("SEXOS_RTW_FIRMWARE_DIR") else {
        eprintln!("[gate.wifi.rtw] real firmware not fetched; skipped");
        return;
    };
    let builtin = Tables::builtin_8852c();
    for name in ["rtw8852c_fw-2.bin", "rtw8852c_fw-1.bin"] {
        let data = std::fs::read(format!("{dir}/{name}")).unwrap();
        let c = Container::parse(&data).unwrap();
        let tb = Tables::with_firmware(&c, 0);
        assert_eq!(tb.from_firmware, [true; 5], "{name} carries every table");
        let pairs = [(tb.bb, builtin.bb), (tb.bb_gain, builtin.bb_gain), (tb.radio[0].0, builtin.radio[0].0),
            (tb.radio[1].0, builtin.radio[1].0), (tb.nctl, builtin.nctl)];
        for (k, (f, b)) in pairs.iter().enumerate() {
            assert_eq!(f.len(), b.len(), "{name} table {k}");
            assert!((0..f.len()).all(|i| f.row(i) == b.row(i)), "{name} table {k} differs");
        }
        assert_eq!(tb.radio[0].1, RfPath::B);
        assert_eq!(tb.radio[1].1, RfPath::A);
        println!("[gate.wifi.rtw.phy] {name}: firmware tables equal Linux {}", t::LINUX_COMMIT);
    }
}
