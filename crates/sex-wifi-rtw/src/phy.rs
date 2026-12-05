// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Baseband (BB) and RF parameter tables: picking the rows meant for this
//! board, and writing them to the chip.
//!
//! A table is a list of `(addr, data)` rows. It opens with "headline" rows
//! (top nibble 0xf) naming the board packages it carries: an RFE type in bits
//! 23:16, a package in 15:8 and a chip cut in 7:0, with 0xff meaning "any".
//! One headline is chosen for the chip's RFE type (from the efuse) and cut.
//! The body then holds plain rows and conditional blocks:
//!
//! - `0x8` IF / `0x9` ELIF rows name a target (bits 27:0);
//! - a `0x4` CHECK row after each opens that branch if its target is the
//!   chosen headline's and no earlier branch of the block was taken;
//! - `0xa` ELSE closes the block's last branch, and its rows are never
//!   written; reaching it with no branch taken stops the whole table;
//! - `0xb` END reopens plain rows.
//!
//! There is no nesting: an inner IF just replaces the target. Every other
//! row is "configured" while the current branch is open. Rows are written
//! through the chip's BB window (MMIO + 0x10000); the RF tables go to the RF
//! registers of one path, directly or through the serial interface (SWSI).
//!
//! Behaviour follows Linux rtw89 (`rtw89_phy_init_reg` and its helpers in
//! phy.c), written from scratch; the tables themselves are Realtek data, in
//! `tables_8852c` (generated) or in the firmware file's elements.

use crate::fw::{element, Container};
use crate::seq::{self, s, Op, Progress, Sequence, Step};
use crate::tables_8852c as t;
use crate::Mmio;

/// The BB/PHY register window inside BAR2 on 802.11ax chips.
pub const CR_BASE: u32 = 0x10000;
/// Direct RF register windows of paths A and B (inside the BB window).
pub const RF_BASE: [u32; 2] = [0xe000, 0xf000];
/// An RF address with this bit set is written through the direct window.
pub const RF_ADSEL: u32 = 1 << 16;
pub const RFREG_MASK: u32 = 0xfffff;
/// SWSI (serial RF access) data word: value 19:0, address 27:20, path 30:28,
/// bit-mask enable 31. BB-relative.
pub const SWSI_DATA: u32 = 0x0370;
pub const SWSI_BIT_MASK: u32 = 0x0374;
/// SWSI status: write busy (24), read busy (25). BB-relative.
pub const SWSI_STATUS: u32 = 0x174c;
pub const SWSI_W_BUSY: u32 = 1 << 24;
pub const SWSI_R_BUSY: u32 = 1 << 25;
/// How long a write waits for SWSI to go idle.
pub const SWSI_TIMEOUT_US: u32 = 30;
/// A BB row with this data is skipped.
pub const BYPASS_CR_DATA: u32 = 0xbabe_cafe;

/// Headline / condition codes (bits 31:28 of a row's address).
pub const HEADLINE: u32 = 0xf;
pub const COND_IF: u32 = 0x8;
pub const COND_ELIF: u32 = 0x9;
pub const COND_ELSE: u32 = 0xa;
pub const COND_END: u32 = 0xb;
pub const COND_CHECK: u32 = 0x4;
pub const DONT_CARE: u8 = 0xff;

/// RF rows the firmware also gets, per path: three pages of 500 words.
pub const H2C_RF_PAGE_WORDS: usize = 500;
pub const H2C_RF_PAGES: usize = 3;
pub const H2C_RF_WORDS: usize = H2C_RF_PAGE_WORDS * H2C_RF_PAGES;
pub const H2C_CAT_OUTSRC: u8 = 2;
pub const H2C_CLASS_RF_REG_A: u8 = 8;
pub const H2C_CLASS_RF_REG_B: u8 = 9;

/// Rows configured per `advance` call before yielding.
pub const ROWS_PER_CALL: u32 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RfPath {
    A = 0,
    B = 1,
}

/// A parameter table, either compiled in or from a firmware element.
#[derive(Clone, Copy, Debug)]
pub enum Table<'a> {
    Rows(&'a [(u32, u32)]),
    /// Little-endian `(addr, data)` words.
    Le(&'a [u8]),
}

impl<'a> Table<'a> {
    pub fn len(&self) -> usize {
        match self {
            Table::Rows(r) => r.len(),
            Table::Le(b) => b.len() / 8,
        }
    }
    pub fn is_empty(&self) -> bool { self.len() == 0 }
    pub fn row(&self, i: usize) -> (u32, u32) {
        match self {
            Table::Rows(r) => r[i],
            Table::Le(b) => {
                let w = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
                (w(i * 8), w(i * 8 + 4))
            }
        }
    }
}

const fn code(addr: u32) -> u32 { addr >> 28 }
const fn target(addr: u32) -> u32 { addr & 0x0fff_ffff }
const fn cond_rfe(addr: u32) -> u8 { (addr >> 16) as u8 }
const fn cond_cv(addr: u32) -> u8 { addr as u8 }
const fn compare(rfe: u8, cv: u8) -> u32 { (rfe as u32) << 16 | cv as u32 }

/// The headline section's length and the chosen headline's index, or `None`
/// when no headline fits ("invalid PHY package": Linux then skips the table).
/// A table without headlines gives `(0, 0)`. Preference: RFE and cut both
/// match exactly (package 0); RFE matches with cut "any"; RFE matches, the
/// highest cut listed; RFE "any", the highest cut listed. Ties among the
/// last two go to the later row.
pub fn select_headline(table: Table<'_>, rfe: u8, cv: u8) -> Option<(usize, usize)> {
    let size = (0..table.len()).take_while(|&i| code(table.row(i).0) == HEADLINE).count();
    if size == 0 { return Some((0, 0)); }
    let addr = |i: usize| table.row(i).0;
    for want in [compare(rfe, cv), compare(rfe, DONT_CARE)] {
        if let Some(i) = (0..size).find(|&i| target(addr(i)) == want) { return Some((size, i)); }
    }
    let mut cv_max = 0u8;
    for rfe_want in [rfe, DONT_CARE] {
        let mut found = None;
        for i in 0..size {
            if cond_rfe(addr(i)) == rfe_want && cond_cv(addr(i)) >= cv_max {
                cv_max = cond_cv(addr(i));
                found = Some(i);
            }
        }
        if let Some(i) = found { return Some((size, i)); }
    }
    None
}

/// What the walker found next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// A row to configure: (index, addr, data).
    Row(usize, u32, u32),
    End,
    /// An ELSE row reached with no branch of its block taken: the rest of
    /// the table is not loaded (Linux: "failed to load CR").
    Abort(usize),
}

/// Walks one table's body for one board package.
#[derive(Clone, Copy, Debug)]
pub struct Walker {
    at: usize,
    cfg_target: u32,
    target: u32,
    matched: bool,
    found: bool,
    done: bool,
}

impl Walker {
    /// `None` when the table has no package for this RFE type and cut.
    pub fn new(table: Table<'_>, rfe: u8, cv: u8) -> Option<Self> {
        let (size, idx) = select_headline(table, rfe, cv)?;
        // With no headline Linux still reads its target from row 0 (unused
        // unless the table has conditions).
        let cfg_target = if table.is_empty() { 0 } else { target(table.row(idx).0) };
        Some(Self { at: size, cfg_target, target: 0, matched: true, found: false, done: false })
    }

    /// The chosen package's target (bits 27:0 of its headline).
    pub fn package(&self) -> u32 { self.cfg_target }

    pub fn next(&mut self, table: Table<'_>) -> Next {
        while !self.done && self.at < table.len() {
            let i = self.at;
            self.at += 1;
            let (addr, data) = table.row(i);
            match code(addr) {
                COND_IF | COND_ELIF => self.target = target(addr),
                COND_ELSE => {
                    self.matched = false;
                    if !self.found { self.done = true; return Next::Abort(i); }
                }
                COND_END => { self.matched = true; self.found = false; }
                COND_CHECK => {
                    if self.found {
                        self.matched = false;
                    } else {
                        self.matched = self.target == self.cfg_target;
                        self.found = self.matched;
                    }
                }
                _ if self.matched => return Next::Row(i, addr, data),
                _ => {}
            }
        }
        self.done = true;
        Next::End
    }
}

/// How a table's rows are interpreted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cfg {
    /// BB registers (also the NCTL table); 0xf9..0xfe are delays.
    Bb,
    /// Gain/RPL tables kept for later (`BbGain`), nothing written.
    BbGain,
    /// RF registers of one path (the v1 RF write, used by the 8852C).
    Rf(RfPath),
}

/// The delay a BB pseudo-address stands for, in microseconds.
pub fn bb_delay_us(addr: u32) -> Option<u32> {
    Some(match addr {
        0xfe => 50_000,
        0xfd => 5_000,
        0xfc => 1_000,
        0xfb => 50,
        0xfa => 5,
        0xf9 => 1,
        _ => return None,
    })
}

/// The RF v1 write only treats 0xfe as a delay (50 ms).
pub const RF_DELAY_ADDR: u32 = 0xfe;
pub const RF_DELAY_US: u32 = 50_000;

pub const GAIN_BANDS: usize = 8;
pub const GAIN_PATHS: usize = 2;
pub const LNA_GAIN_NUM: usize = 7;
pub const TIA_GAIN_NUM: usize = 2;
pub const RXSC_NUM_40: usize = 9;
pub const RXSC_NUM_80: usize = 13;
pub const RXSC_NUM_160: usize = 15;

/// Receive gain tables from the BB gain table (Linux `rtw89_phy_bb_gain_info`),
/// per gain band (2G, 5G L/M/H, 6G L/M/H/UH) and path. Used later when a
/// channel is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BbGain {
    pub lna_gain: [[[i8; LNA_GAIN_NUM]; GAIN_PATHS]; GAIN_BANDS],
    pub tia_gain: [[[i8; TIA_GAIN_NUM]; GAIN_PATHS]; GAIN_BANDS],
    pub lna_gain_bypass: [[[i8; LNA_GAIN_NUM]; GAIN_PATHS]; GAIN_BANDS],
    pub lna_op1db: [[[i8; LNA_GAIN_NUM]; GAIN_PATHS]; GAIN_BANDS],
    /// TIA0 with LNA0..6, then TIA1 with LNA6.
    pub tia_lna_op1db: [[[i8; LNA_GAIN_NUM + 1]; GAIN_PATHS]; GAIN_BANDS],
    pub rpl_ofst_20: [[i8; GAIN_PATHS]; GAIN_BANDS],
    pub rpl_ofst_40: [[[i8; RXSC_NUM_40]; GAIN_PATHS]; GAIN_BANDS],
    pub rpl_ofst_80: [[[i8; RXSC_NUM_80]; GAIN_PATHS]; GAIN_BANDS],
    pub rpl_ofst_160: [[[i8; RXSC_NUM_160]; GAIN_PATHS]; GAIN_BANDS],
    /// Rows Linux warns about and ignores (unknown type, delay rows, ...).
    pub ignored: u32,
}

impl BbGain {
    pub const fn new() -> Self {
        Self {
            lna_gain: [[[0; LNA_GAIN_NUM]; GAIN_PATHS]; GAIN_BANDS],
            tia_gain: [[[0; TIA_GAIN_NUM]; GAIN_PATHS]; GAIN_BANDS],
            lna_gain_bypass: [[[0; LNA_GAIN_NUM]; GAIN_PATHS]; GAIN_BANDS],
            lna_op1db: [[[0; LNA_GAIN_NUM]; GAIN_PATHS]; GAIN_BANDS],
            tia_lna_op1db: [[[0; LNA_GAIN_NUM + 1]; GAIN_PATHS]; GAIN_BANDS],
            rpl_ofst_20: [[0; GAIN_PATHS]; GAIN_BANDS],
            rpl_ofst_40: [[[0; RXSC_NUM_40]; GAIN_PATHS]; GAIN_BANDS],
            rpl_ofst_80: [[[0; RXSC_NUM_80]; GAIN_PATHS]; GAIN_BANDS],
            rpl_ofst_160: [[[0; RXSC_NUM_160]; GAIN_PATHS]; GAIN_BANDS],
            ignored: 0,
        }
    }

    /// One gain-table row. The address packs, low byte first: a type (or RX
    /// subchannel start in 3:0 and bandwidth in 7:4), the path, the gain
    /// band and the kind of entry. `rfe` is the board's RFE type.
    pub fn apply_row(&mut self, addr: u32, data: u32, rfe: u8) {
        let [kind, path, band, cfg] = addr.to_le_bytes();
        let (path, band) = (path as usize, band as usize);
        if band >= GAIN_BANDS || path >= GAIN_PATHS { return; }
        if (0xf9..=0xfe).contains(&addr) { self.ignored += 1; return; }
        let bytes = data.to_le_bytes().map(|b| b as i8);
        let fill = |dst: &mut [i8], from: usize, n: usize| dst[from..from + n].copy_from_slice(&bytes[..n]);
        let ok = match (cfg, kind) {
            (0, 0) => { fill(&mut self.lna_gain[band][path], 0, 4); true }
            (0, 1) => { fill(&mut self.lna_gain[band][path], 4, 3); true }
            (0, 2) => { fill(&mut self.tia_gain[band][path], 0, 2); true }
            (1, _) => self.rpl_row(kind & 0xf, kind >> 4, path, band, &bytes),
            (2, 0) => { fill(&mut self.lna_gain_bypass[band][path], 0, 4); true }
            (2, 1) => { fill(&mut self.lna_gain_bypass[band][path], 4, 3); true }
            (3, 0) => { fill(&mut self.lna_op1db[band][path], 0, 4); true }
            (3, 1) => { fill(&mut self.lna_op1db[band][path], 4, 3); true }
            (3, 2) => { fill(&mut self.tia_lna_op1db[band][path], 0, 4); true }
            (3, 3) => { fill(&mut self.tia_lna_op1db[band][path], 4, 4); true }
            // Only eFEM boards (RFE 50 and up) carry type 4, and nothing reads it.
            (4, _) if rfe < 50 => true,
            _ => false,
        };
        if !ok { self.ignored += 1; }
    }

    /// RPL offsets: bandwidth 0..3 = 20/40/80/160 MHz; the subchannel start
    /// picks which entries the row's bytes fill.
    fn rpl_row(&mut self, start: u8, bw: u8, path: usize, band: usize, b: &[i8; 4]) -> bool {
        let start = start as usize;
        let put = |dst: &mut [i8], n: usize| dst[start..start + n].copy_from_slice(&b[..n]);
        match (bw, start) {
            (0, _) => self.rpl_ofst_20[band][path] = b[0],
            (1, 0) => self.rpl_ofst_40[band][path][0] = b[0],
            (1, 1) => put(&mut self.rpl_ofst_40[band][path], 2),
            (2, 0) => self.rpl_ofst_80[band][path][0] = b[0],
            (2, 1) => put(&mut self.rpl_ofst_80[band][path], 4),
            (2, 9) => put(&mut self.rpl_ofst_80[band][path], 2),
            (3, 0) => self.rpl_ofst_160[band][path][0] = b[0],
            (3, 1) | (3, 5) | (3, 9) => put(&mut self.rpl_ofst_160[band][path], 4),
            (3, 13) => put(&mut self.rpl_ofst_160[band][path], 2),
            // A known bandwidth with another start is silently ignored.
            (1..=3, _) => {}
            _ => return false,
        }
        true
    }
}

impl Default for BbGain {
    fn default() -> Self { Self::new() }
}

/// What applying the tables leaves for later: the gain tables and the RF rows
/// the firmware gets once a path is done. Caller-owned (about 7 KiB).
pub struct Store {
    pub gain: BbGain,
    /// `addr << 20 | data` for each RF row at address 0x100 or above.
    pub rf_words: [u32; H2C_RF_WORDS],
    pub rf_count: usize,
    /// Rows beyond the three pages (Linux drops them with a warning).
    pub rf_dropped: u32,
}

impl Store {
    pub const fn new() -> Self { Self { gain: BbGain::new(), rf_words: [0; H2C_RF_WORDS], rf_count: 0, rf_dropped: 0 } }

    fn keep_rf(&mut self, addr: u32, data: u32) {
        if self.rf_count >= H2C_RF_WORDS { self.rf_dropped += 1; return; }
        self.rf_words[self.rf_count] = addr << 20 | data;
        self.rf_count += 1;
    }

    /// The pending RF words cut into firmware pages: (page, words).
    pub fn rf_pages(&self) -> impl Iterator<Item = (u8, &[u32])> {
        self.rf_words[..self.rf_count].chunks(H2C_RF_PAGE_WORDS).enumerate().map(|(i, c)| (i as u8, c))
    }
}

impl Default for Store {
    fn default() -> Self { Self::new() }
}

/// One RF-register page for the firmware (category OUTSRC, class RF_REG_A or
/// _B, function = page), with its 8-byte command header. A receive ack is
/// asked for on every fourth sequence number, as on all 802.11ax chips.
/// Returns the packet length (`out` needs 8 + 4 * words bytes).
pub fn rf_reg_h2c_packet(path: RfPath, page: u8, words: &[u32], seq: u8, out: &mut [u8]) -> usize {
    let class = if path == RfPath::A { H2C_CLASS_RF_REG_A } else { H2C_CLASS_RF_REG_B };
    let h = crate::h2c::Header::command(H2C_CAT_OUTSRC, class, page, seq, false, false);
    let n = words.len() * 4;
    out[..crate::h2c::HEADER_BYTES].copy_from_slice(&h.encode(n));
    for (i, w) in words.iter().enumerate() {
        out[crate::h2c::HEADER_BYTES + i * 4..][..4].copy_from_slice(&w.to_le_bytes());
    }
    crate::h2c::HEADER_BYTES + n
}

/// How applying one table ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Running,
    /// Every selected row configured.
    Complete,
    /// No headline for this RFE type / cut: nothing applied.
    NoPackage,
    /// Stopped at an ELSE row no branch had matched; rows before it applied.
    Aborted { row: usize },
}

/// Applies one table, a bounded number of rows per call. Delay rows, the
/// settle time after a direct RF write and SWSI busy waits come back as
/// `More { wait_us }`: the caller must wait at least that long.
pub struct Apply<'a> {
    table: Table<'a>,
    cfg: Cfg,
    rfe: u8,
    walker: Option<Walker>,
    pub outcome: Outcome,
    /// An RF row waiting for SWSI to go idle, and when that wait ends.
    pending: Option<(u32, u32)>,
    deadline: Option<u64>,
    /// Rows configured (writes, delays, bypasses, gain rows, stored).
    pub rows: u32,
    pub writes: u32,
    /// Sum of the delay rows, in microseconds.
    pub delay_us: u64,
    /// RF rows dropped because SWSI stayed busy (Linux logs and goes on).
    pub swsi_timeouts: u32,
}

impl<'a> Apply<'a> {
    pub fn new(table: Table<'a>, cfg: Cfg, rfe: u8, cv: u8) -> Self {
        let walker = Walker::new(table, rfe, cv);
        let outcome = if walker.is_some() { Outcome::Running } else { Outcome::NoPackage };
        Self { table, cfg, rfe, walker, outcome, pending: None, deadline: None, rows: 0, writes: 0, delay_us: 0, swsi_timeouts: 0 }
    }

    pub fn done(&self) -> bool { self.outcome != Outcome::Running }

    pub fn advance(&mut self, m: &mut impl Mmio, store: &mut Store, now_us: u64) -> Progress {
        let mut budget = ROWS_PER_CALL;
        loop {
            if let Some((addr, data)) = self.pending {
                let path = match self.cfg { Cfg::Rf(p) => p, _ => unreachable!() };
                if m.read32(CR_BASE + SWSI_STATUS) & (SWSI_W_BUSY | SWSI_R_BUSY) != 0 {
                    let t = *self.deadline.get_or_insert(now_us + SWSI_TIMEOUT_US as u64);
                    if now_us < t { return Progress::More { wait_us: 1 }; }
                    self.swsi_timeouts += 1;
                } else {
                    swsi_write(m, path, addr, data);
                    self.writes += 1;
                }
                self.pending = None;
                self.deadline = None;
                if addr >= 0x100 { store.keep_rf(addr, data); }
            }
            let Some(w) = self.walker.as_mut() else { return Progress::Done };
            if self.outcome != Outcome::Running { return Progress::Done; }
            if budget == 0 { return Progress::More { wait_us: 0 }; }
            let (addr, data) = match w.next(self.table) {
                Next::Row(_, a, d) => (a, d),
                Next::End => { self.outcome = Outcome::Complete; return Progress::Done; }
                Next::Abort(row) => { self.outcome = Outcome::Aborted { row }; return Progress::Done; }
            };
            budget -= 1;
            self.rows += 1;
            match self.cfg {
                Cfg::Bb => {
                    if let Some(us) = bb_delay_us(addr) {
                        self.delay_us += us as u64;
                        return Progress::More { wait_us: us };
                    }
                    if data != BYPASS_CR_DATA {
                        m.write32(CR_BASE + addr, data);
                        self.writes += 1;
                    }
                }
                Cfg::BbGain => store.gain.apply_row(addr, data, self.rfe),
                Cfg::Rf(path) => {
                    if addr == RF_DELAY_ADDR {
                        self.delay_us += RF_DELAY_US as u64;
                        return Progress::More { wait_us: RF_DELAY_US };
                    }
                    if addr & RF_ADSEL != 0 {
                        let reg = CR_BASE + RF_BASE[path as usize] + ((addr & 0xff) << 2);
                        let v = m.read32(reg);
                        m.write32(reg, (v & !RFREG_MASK) | (data & RFREG_MASK));
                        self.writes += 1;
                        store.keep_rf(addr, data);
                        // Linux waits 1 us after every direct RF write.
                        return Progress::More { wait_us: 1 };
                    }
                    // Serial path: wait for SWSI idle first (handled above).
                    self.pending = Some((addr, data));
                }
            }
        }
    }
}

/// A full 20-bit RF write through SWSI (no bit mask). The data word is
/// written read-modify-write with a full mask, as Linux does.
fn swsi_write(m: &mut impl Mmio, path: RfPath, addr: u32, data: u32) {
    let word = (path as u32 & 0x7) << 28 | (addr & 0xff) << 20 | (data & RFREG_MASK);
    let _ = m.read32(CR_BASE + SWSI_DATA);
    m.write32(CR_BASE + SWSI_DATA, word);
}

/// The tables to apply. Linux prefers tables carried in the firmware file
/// (elements) and falls back to the compiled-in ones.
#[derive(Clone, Copy, Debug)]
pub struct Tables<'a> {
    pub bb: Table<'a>,
    pub bb_gain: Table<'a>,
    /// In Linux's path-loop order: entry 0 is radio B, entry 1 radio A (the
    /// 8852C lists them that way), each with the path it writes.
    pub radio: [(Table<'a>, RfPath); 2],
    pub nctl: Table<'a>,
    /// Which of bb, bb_gain, radio[0], radio[1], nctl came from the firmware.
    pub from_firmware: [bool; 5],
}

impl Tables<'static> {
    /// The tables compiled from Linux's rtw8852c_table.c.
    pub fn builtin_8852c() -> Self {
        Self {
            bb: Table::Rows(&t::BB),
            bb_gain: Table::Rows(&t::BB_GAIN),
            radio: [(Table::Rows(&t::RADIO_B), RfPath::B), (Table::Rows(&t::RADIO_A), RfPath::A)],
            nctl: Table::Rows(&t::NCTL),
            from_firmware: [false; 5],
        }
    }
}

impl<'a> Tables<'a> {
    /// Overrides the built-in tables with the firmware file's elements: the
    /// first element of each kind wins, elements for another chip variant
    /// (`aid` not 0 and not `chip_aid`) are skipped, and a radio element goes
    /// to the path-loop slot its body's first byte names. The 8852C's own
    /// variant id is 0 (Linux reads it only on other chips).
    pub fn with_firmware(container: &Container<'a>, chip_aid: u16) -> Self {
        let mut me: Tables<'a> = Tables::builtin_8852c();
        for e in container.elements() {
            if e.aid != 0 && e.aid != chip_aid { continue; }
            let rows = e.body.get(8..).map(|b| &b[..b.len() / 8 * 8]).unwrap_or(&[]);
            let table = Table::Le(rows);
            let slot = match e.id {
                element::BB_REG => 0,
                element::BB_GAIN => 1,
                element::RADIO_A | element::RADIO_B => match e.body.first() {
                    Some(0) => 2,
                    Some(1) => 3,
                    _ => continue,
                },
                element::RF_NCTL => 4,
                _ => continue,
            };
            if me.from_firmware[slot] { continue; }
            me.from_firmware[slot] = true;
            match slot {
                0 => me.bb = table,
                1 => me.bb_gain = table,
                2 | 3 => {
                    let path = if e.id == element::RADIO_A { RfPath::A } else { RfPath::B };
                    me.radio[slot - 2] = (table, path);
                }
                _ => me.nctl = table,
            }
        }
        me
    }
}

/// R_S0/S1_HW_SI_DIS (write/read trigger disable, bits 30:28) and
/// R_RSTB_ASYNC (bit 1, all-BB reset), BB-relative.
pub const S0_HW_SI_DIS: u32 = 0x1200;
pub const S1_HW_SI_DIS: u32 = 0x3200;
pub const HW_SI_DIS_W_R_TRIG: u32 = 0x7 << 28;
pub const RSTB_ASYNC: u32 = 0x0704;
pub const RSTB_ASYNC_ALL: u32 = 1 << 1;

/// The 8852C BB reset run after the BB tables (PHY 0 only; no DBCC).
pub static BB_RESET: &[Step] = &[
    s("hw si s0 off", Op::Field(CR_BASE + S0_HW_SI_DIS, HW_SI_DIS_W_R_TRIG, HW_SI_DIS_W_R_TRIG)),
    s("hw si s1 off", Op::Field(CR_BASE + S1_HW_SI_DIS, HW_SI_DIS_W_R_TRIG, HW_SI_DIS_W_R_TRIG)),
    s("hw si settle", Op::Sleep(1)),
    s("bb reset release", Op::Set(CR_BASE + RSTB_ASYNC, RSTB_ASYNC_ALL)),
    s("bb reset assert", Op::Clear(CR_BASE + RSTB_ASYNC, RSTB_ASYNC_ALL)),
    s("hw si s0 on", Op::Field(CR_BASE + S0_HW_SI_DIS, HW_SI_DIS_W_R_TRIG, 0)),
    s("hw si s1 on", Op::Field(CR_BASE + S1_HW_SI_DIS, HW_SI_DIS_W_R_TRIG, 0)),
    s("bb reset release again", Op::Set(CR_BASE + RSTB_ASYNC, RSTB_ASYNC_ALL)),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Bb,
    /// `rtw8852c_init_txpwr_unit`, which Linux runs between the BB table
    /// and the BB gain table (`dm::INIT_TXPWR_UNIT`).
    TxpwrUnit,
    BbGain,
    BbReset,
    /// Path-loop slot 0 / 1 (radio B, then radio A on the 8852C).
    Rf(u8),
    /// The slot's RF rows are waiting to go to the firmware.
    RfH2c(u8),
    Done,
}

/// What `PhyInit::advance` wants next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhyStep {
    More { wait_us: u32 },
    /// Send `Store::rf_pages` for this path (`rf_reg_h2c_packet`), then call
    /// `rf_h2c_sent`.
    SendRfH2c { path: RfPath },
    Done,
}

/// Table outcomes, for the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub bb: Outcome,
    pub bb_gain: Outcome,
    pub radio: [Outcome; 2],
    pub writes: u32,
    pub swsi_timeouts: u32,
}

/// BB and RF table bring-up in Linux's order (`rtw89_phy_init_bb_reg` then
/// `rtw89_phy_init_rf_reg`): BB table, the TX power unit setup, BB gain
/// table, BB reset, then each RF path followed by its firmware pages. Needs
/// the BB/RF block enabled first.
pub struct PhyInit<'a> {
    pub stage: Stage,
    tables: Tables<'a>,
    rfe: u8,
    cv: u8,
    apply: Apply<'a>,
    seq: Sequence,
    pub report: Report,
}

impl<'a> PhyInit<'a> {
    /// `rfe` from the efuse (`efuse::Info::rfe_type`), `cv` the chip cut
    /// (`devices::chip_cut`).
    pub fn new(tables: Tables<'a>, rfe: u8, cv: u8) -> Self {
        Self {
            stage: Stage::Bb, tables, rfe, cv,
            apply: Apply::new(tables.bb, Cfg::Bb, rfe, cv),
            seq: Sequence::new(&crate::dm::INIT_TXPWR_UNIT),
            report: Report { bb: Outcome::Running, bb_gain: Outcome::Running, radio: [Outcome::Running; 2], writes: 0, swsi_timeouts: 0 },
        }
    }

    pub fn advance(&mut self, m: &mut impl Mmio, store: &mut Store, now_us: u64) -> Result<PhyStep, seq::Error> {
        loop {
            match self.stage {
                Stage::Bb | Stage::BbGain | Stage::Rf(_) => {
                    if let Progress::More { wait_us } = self.apply.advance(m, store, now_us) {
                        return Ok(PhyStep::More { wait_us });
                    }
                    self.report.writes += self.apply.writes;
                    self.report.swsi_timeouts += self.apply.swsi_timeouts;
                    let out = self.apply.outcome;
                    match self.stage {
                        Stage::Bb => { self.report.bb = out; self.stage = Stage::TxpwrUnit; }
                        Stage::BbGain => { self.report.bb_gain = out; self.stage = Stage::BbReset; }
                        Stage::Rf(i) => { self.report.radio[i as usize] = out; self.stage = Stage::RfH2c(i); }
                        _ => unreachable!(),
                    }
                }
                Stage::TxpwrUnit => {
                    if let Progress::More { wait_us } = self.seq.advance(m, now_us)? { return Ok(PhyStep::More { wait_us }); }
                    self.seq = Sequence::new(BB_RESET);
                    self.stage = Stage::BbGain;
                    self.apply = Apply::new(self.tables.bb_gain, Cfg::BbGain, self.rfe, self.cv);
                }
                Stage::BbReset => {
                    if let Progress::More { wait_us } = self.seq.advance(m, now_us)? { return Ok(PhyStep::More { wait_us }); }
                    self.start_rf(0, store);
                }
                Stage::RfH2c(i) => {
                    if store.rf_count == 0 { self.rf_h2c_sent(store); continue; }
                    return Ok(PhyStep::SendRfH2c { path: self.tables.radio[i as usize].1 });
                }
                Stage::Done => return Ok(PhyStep::Done),
            }
        }
    }

    fn start_rf(&mut self, slot: u8, store: &mut Store) {
        store.rf_count = 0;
        let (table, path) = self.tables.radio[slot as usize];
        self.apply = Apply::new(table, Cfg::Rf(path), self.rfe, self.cv);
        self.stage = Stage::Rf(slot);
    }

    /// The firmware has the current path's RF pages: go on.
    pub fn rf_h2c_sent(&mut self, store: &mut Store) {
        if let Stage::RfH2c(i) = self.stage {
            store.rf_count = 0;
            if i == 0 { self.start_rf(1, store); } else { self.stage = Stage::Done; }
        }
    }
}

/// NCTL block registers (BB-relative) for its pre-init and readiness poll.
pub const IOQ_IQK_DPK: u32 = 0x0c60;
pub const GNT_BT_WGT_EN: u32 = 0x0c6c;
pub const P0_PATH_RST: u32 = 0x58ac;
pub const P1_PATH_RST: u32 = 0x78ac;
pub const NCTL_CFG: u32 = 0x8000;
pub const NCTL_POLL: u32 = 0x8080;
pub const NCTL_POLL_INTERVAL_US: u32 = 10;
pub const NCTL_POLL_TIMEOUT_US: u32 = 1000;

/// Clocks and resets for IQK/DPK, then the NCTL "check" mode.
pub static NCTL_PREINIT: &[Step] = &[
    s("iqk dpk clocks", Op::Set(CR_BASE + IOQ_IQK_DPK, 0x3)),
    s("bt weight", Op::Set(CR_BASE + GNT_BT_WGT_EN, 0x1)),
    s("path a reset", Op::Set(CR_BASE + P0_PATH_RST, 0x0800_0000)),
    s("path b reset", Op::Set(CR_BASE + P1_PATH_RST, 0x0800_0000)),
    s("nctl check mode", Op::Write(CR_BASE + NCTL_CFG, 0x8)),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NctlStage { Pre, Poke, Read, Table, Done }

/// The NCTL table (Linux `rtw89_phy_init_rf_nctl`): pre-init, a readiness
/// poll (write 4 to 0x8080, wait 1 us, read back 4; every 10 us for up to
/// 1 ms; a timeout is only logged), then the table as BB rows. Linux runs
/// this inside `rtw89_phy_dm_init`, after the BB/RF tables.
pub struct Nctl<'a> {
    stage: NctlStage,
    seq: Sequence,
    apply: Apply<'a>,
    deadline: Option<u64>,
    /// The poll never saw 4.
    pub poll_timeout: bool,
    pub polls: u32,
}

impl<'a> Nctl<'a> {
    pub fn new(table: Table<'a>, rfe: u8, cv: u8) -> Self {
        Self { stage: NctlStage::Pre, seq: Sequence::new(NCTL_PREINIT), apply: Apply::new(table, Cfg::Bb, rfe, cv),
            deadline: None, poll_timeout: false, polls: 0 }
    }

    pub fn outcome(&self) -> Outcome { self.apply.outcome }

    pub fn advance(&mut self, m: &mut impl Mmio, store: &mut Store, now_us: u64) -> Result<Progress, seq::Error> {
        loop {
            match self.stage {
                NctlStage::Pre => {
                    if let Progress::More { wait_us } = self.seq.advance(m, now_us)? { return Ok(Progress::More { wait_us }); }
                    self.deadline = Some(now_us + NCTL_POLL_TIMEOUT_US as u64);
                    self.stage = NctlStage::Poke;
                }
                NctlStage::Poke => {
                    m.write32(CR_BASE + NCTL_POLL, 0x4);
                    self.stage = NctlStage::Read;
                    return Ok(Progress::More { wait_us: 1 });
                }
                NctlStage::Read => {
                    self.polls += 1;
                    if m.read32(CR_BASE + NCTL_POLL) == 0x4 {
                        self.stage = NctlStage::Table;
                    } else if self.deadline.is_some_and(|t| now_us >= t) {
                        self.poll_timeout = true;
                        self.stage = NctlStage::Table;
                    } else {
                        self.stage = NctlStage::Poke;
                        return Ok(Progress::More { wait_us: NCTL_POLL_INTERVAL_US });
                    }
                }
                NctlStage::Table => {
                    if let Progress::More { wait_us } = self.apply.advance(m, store, now_us) { return Ok(Progress::More { wait_us }); }
                    self.stage = NctlStage::Done;
                }
                NctlStage::Done => return Ok(Progress::Done),
            }
        }
    }
}
