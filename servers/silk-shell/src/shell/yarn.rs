// SPDX-License-Identifier: GPL-3.0-only
//! Yarn session, Spindle command line and Spiderweb search.
use crate::*;

/// Header bar height for the Spindle terminal status line, in pixels.
const SPINDLE_HEADER_H: u32 = 28;
/// Height of each output line/row in the Spindle display, in pixels.
const SPINDLE_ROW_H: u32 = 26;
/// Gap between row fill rects in the Spindle display, in pixels.
const SPINDLE_ROW_GAP: u32 = 2;
/// Max rows with visual fill rects. Header takes rect_index=0; rows get 1-7.
const SPINDLE_ROW_RECTS: u8 = 7;

// ── Catppuccin Mocha palette (0x00RRGGBB — no alpha; sexdisplay ignores alpha) ──
// Font plan: JetBrains Mono WOFF2 → offline bitmap converter → u8 table in sex-graphics.
// Current font: 5×7 ASCII bitmap (safe, no TTF parser needed).
const CAT_TEXT:      u64 = 0x00CDD6F4;
const CAT_OVERLAY2:  u64 = 0x009399B2;
const CAT_PEACH:     u64 = 0x00FAB387;
const CAT_MAUVE:     u64 = 0x00CBA6F7;

static mut SPINDLE_VI_PREV_BUF: [u8; YARN_CMD_BUF_CAP] = [0u8; YARN_CMD_BUF_CAP];
static mut SPINDLE_VI_PREV_LEN: usize = 0;

/// Last command status: true=recognized, false=unknown. Used by Stargate status segment.
static mut SPINDLE_LAST_CMD_OK: bool = true;

// ── Spiderweb fuzzy finder state (bounded, no heap) ───────────────────────
const SPIDERWEB_QUERY_CAP: usize = 64;
const SPIDERWEB_RESULT_CAP: usize = 7; // matches available display band slots

static mut SPIDERWEB_MODE: SpiderwebMode = SpiderwebMode::History;
static mut SPIDERWEB_QUERY: [u8; SPIDERWEB_QUERY_CAP] = [0u8; SPIDERWEB_QUERY_CAP];
static mut SPIDERWEB_QUERY_LEN: usize = 0;
static mut SPIDERWEB_RESULTS: [[u8; YARN_CMD_BUF_CAP]; SPIDERWEB_RESULT_CAP] =
    [[0u8; YARN_CMD_BUF_CAP]; SPIDERWEB_RESULT_CAP];
static mut SPIDERWEB_RESULT_LENS: [usize; SPIDERWEB_RESULT_CAP] = [0; SPIDERWEB_RESULT_CAP];
static mut SPIDERWEB_RESULT_COUNT: usize = 0;
static mut SPIDERWEB_SELECTED: usize = 0;

// ── Spindle session/pane model (bounded, no heap) ────────────────────────────
/// Scrollback lines kept per session (64 × 80 bytes = 5 KiB each, 10 KiB for 2).
const SESSION_SB_LINES: usize = 64;

/// Saved state for one Spindle session (swapped in/out of YARN + vi statics).
pub(crate) struct SpindleSessionState {
    pub(crate) cmd_buf: [u8; YARN_CMD_BUF_CAP],
    pub(crate) cmd_len: usize,
    pub(crate) vi_normal: bool,
    pub(crate) vi_cur: usize,
    pub(crate) vi_pending_d: bool,
    pub(crate) vi_prev_buf: [u8; YARN_CMD_BUF_CAP],
    pub(crate) vi_prev_len: usize,
    pub(crate) output_lines: [[u8; YARN_OUTPUT_LINE_CAP]; YARN_OUTPUT_LINES],
    pub(crate) output_count: usize,
    pub(crate) sb_ring: [[u8; SPINDLE_SB_LINE_CAP]; SESSION_SB_LINES],
    pub(crate) sb_write: usize,
    pub(crate) sb_total: u32,
    pub(crate) history: [[u8; YARN_CMD_BUF_CAP]; YARN_HISTORY_CAP],
    pub(crate) history_count: usize,
    pub(crate) history_pos: i64,
    pub(crate) label: [u8; 16],
}

static mut SPINDLE_SESSIONS: [SpindleSessionState; SPINDLE_SESSION_COUNT] = [
    SpindleSessionState {
        cmd_buf: [0u8; YARN_CMD_BUF_CAP], cmd_len: 0,
        vi_normal: false, vi_cur: 0, vi_pending_d: false,
        vi_prev_buf: [0u8; YARN_CMD_BUF_CAP], vi_prev_len: 0,
        output_lines: [[0u8; YARN_OUTPUT_LINE_CAP]; YARN_OUTPUT_LINES], output_count: 0,
        sb_ring: [[0u8; SPINDLE_SB_LINE_CAP]; SESSION_SB_LINES], sb_write: 0, sb_total: 0,
        history: [[0u8; YARN_CMD_BUF_CAP]; YARN_HISTORY_CAP], history_count: 0, history_pos: -1,
        label: *b"session-0       ",
    },
    SpindleSessionState {
        cmd_buf: [0u8; YARN_CMD_BUF_CAP], cmd_len: 0,
        vi_normal: false, vi_cur: 0, vi_pending_d: false,
        vi_prev_buf: [0u8; YARN_CMD_BUF_CAP], vi_prev_len: 0,
        output_lines: [[0u8; YARN_OUTPUT_LINE_CAP]; YARN_OUTPUT_LINES], output_count: 0,
        sb_ring: [[0u8; SPINDLE_SB_LINE_CAP]; SESSION_SB_LINES], sb_write: 0, sb_total: 0,
        history: [[0u8; YARN_CMD_BUF_CAP]; YARN_HISTORY_CAP], history_count: 0, history_pos: -1,
        label: *b"session-1       ",
    },
];

/// Append an output line to the Yarn output ring buffer.
pub(crate) unsafe fn yarn_append_output(text: &[u8]) {
    let yarn = &mut YARN;
    if yarn.output_count < YARN_OUTPUT_LINES {
        yarn.output_count += 1;
    }
    // Shift lines up (discard oldest).
    for i in 1..YARN_OUTPUT_LINES {
        yarn.output_lines[i - 1] = yarn.output_lines[i];
    }
    // Write new line (trim to fit).
    let line = &mut yarn.output_lines[YARN_OUTPUT_LINES - 1];
    for (i, &b) in text.iter().enumerate() {
        if i >= YARN_OUTPUT_LINE_CAP - 1 { break; }
        line[i] = b;
    }
    // ── [spindle.scrollback.push] — push to bounded scrollback ring ──
    let n = text.len().min(SPINDLE_SB_LINE_CAP);
    let dst = &mut yarn.sb_ring[yarn.sb_write];
    dst[..n].copy_from_slice(&text[..n]);
    for i in n..SPINDLE_SB_LINE_CAP { dst[i] = 0; }
    yarn.sb_write = (yarn.sb_write + 1) % SPINDLE_SB_LINES;
    yarn.sb_total = yarn.sb_total.saturating_add(1);
    if yarn.sb_offset > 0 { yarn.sb_offset = yarn.sb_offset.saturating_sub(1); }
    serial_println!("[spindle.scrollback.push] total={} len={}", yarn.sb_total, n);
    serial_println!("[spindle.output.append] len={}", text.len().min(YARN_OUTPUT_LINE_CAP - 1));
}

/// Yarn built-in: help — list available commands.
unsafe fn yarn_cmd_help() {
    serial_println!("[spindle.command.help]");
    yarn_append_output(b"help clear echo about time pd scene routes faults");
    yarn_append_output(b"session panes history status");
}

/// Yarn built-in: clear — reset output ring and scrollback.
unsafe fn yarn_cmd_clear() {
    serial_println!("[spindle.command.clear]");
    for i in 0..YARN_OUTPUT_LINES {
        YARN.output_lines[i] = [0u8; YARN_OUTPUT_LINE_CAP];
    }
    YARN.output_count = 0;
    // Reset scrollback ring.
    YARN.sb_ring = [[0u8; SPINDLE_SB_LINE_CAP]; SPINDLE_SB_LINES];
    YARN.sb_write = 0;
    YARN.sb_total = 0;
    YARN.sb_offset = 0;
}

/// Yarn built-in: echo — echo arguments back.
unsafe fn yarn_cmd_echo(args: &[u8]) {
    let trimmed = trim_ascii(args);
    serial_println!("[spindle.command.echo] args={:?}", trimmed);
    if trimmed.is_empty() {
        yarn_append_output(b"");
    } else {
        yarn_append_output(trimmed);
    }
}

/// Yarn built-in: about — system info.
unsafe fn yarn_cmd_about() {
    serial_println!("[spindle.command.about]");
    yarn_append_output(b"SexOS 0.2 - Spindle terminal");
    yarn_append_output(b"No POSIX, no TTY, no PTY");
}

/// Yarn built-in: time — show system boot time or clock reading.
unsafe fn yarn_cmd_time() {
    serial_println!("[spindle.command.time]");
    // Read boot seconds from kernel (sys_tick or similar).
    // For V1, display a placeholder.
    yarn_append_output(b"System time: TBD (no RTC read in V1)");
}

/// Yarn built-in: pd — list active PDs.
unsafe fn yarn_cmd_pd() {
    serial_println!("[spindle.command.pd]");
    // PD list from known shell slots.
    // For V1, display known PD IDs.
    yarn_append_output(b"PD slots: 5=display 6=shell 7=silkbar 10=store 11=quil 12=bell");
}

/// Yarn built-in: scene — list scenes.
unsafe fn yarn_cmd_scene() {
    serial_println!("[spindle.command.scene]");
    // List active scene and frame counts.
    let active = ACTIVE_SCENE_IDX;
    let mut count = 0u8;
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.scene_id == active as u8 {
                count += 1;
            }
        }
    }
    // Simple output for V1.
    yarn_append_output(b"Active scene: 0");
}

/// Yarn built-in: routes — surface route map.
unsafe fn yarn_cmd_routes() {
    serial_println!("[spindle.command.routes]");
    yarn_append_output(b"200=linen 201=quil 202=mesh");
    yarn_append_output(b"203=collar 204=bell 0x98=palette 0x99=spindle");
}

/// Yarn built-in: faults — error counters.
unsafe fn yarn_cmd_faults() {
    serial_println!("[spindle.command.faults]");
    yarn_append_output(b"No fault counters tracked in V1");
}

/// Trim leading/trailing whitespace (space, tab, newline) from a byte slice.
fn trim_ascii(s: &[u8]) -> &[u8] {
    let start = s.iter().position(|&b| b != b' ' && b != b'\t' && b != b'\n').unwrap_or(s.len());
    let end = s.iter().rposition(|&b| b != b' ' && b != b'\t' && b != b'\n').map(|i| i + 1).unwrap_or(start);
    &s[start..end]
}

// ── Spindle structured result model ─────────────────────────────────────────
const RESULT_TEXT_CAP: usize = 80;
const RESULT_MAX_ROWS: usize = 4;

#[derive(Clone, Copy, PartialEq)]
#[repr(u8)]
pub(crate) enum SpindleResultKind { Text = 0, Int = 1, Bool = 2, Error = 3, Table = 4 }

#[derive(Clone, Copy)]
pub(crate) struct SpindleResult {
    pub(crate) kind: SpindleResultKind,
    pub(crate) text: [u8; RESULT_TEXT_CAP],
    pub(crate) text_len: usize,
    pub(crate) int_val: i64,
    pub(crate) bool_val: bool,
    pub(crate) rows: [[u8; YARN_OUTPUT_LINE_CAP]; RESULT_MAX_ROWS],
    pub(crate) row_lens: [usize; RESULT_MAX_ROWS],
    pub(crate) row_count: usize,
}

impl SpindleResult {
    pub(crate) fn zero() -> Self {
        SpindleResult {
            kind: SpindleResultKind::Text,
            text: [0u8; RESULT_TEXT_CAP], text_len: 0,
            int_val: 0, bool_val: false,
            rows: [[0u8; YARN_OUTPUT_LINE_CAP]; RESULT_MAX_ROWS],
            row_lens: [0usize; RESULT_MAX_ROWS], row_count: 0,
        }
    }
    pub(crate) fn new_text(msg: &[u8]) -> Self {
        let mut r = Self::zero();
        let n = msg.len().min(RESULT_TEXT_CAP);
        r.text[..n].copy_from_slice(&msg[..n]);
        r.text_len = n;
        r
    }
    pub(crate) fn new_error(msg: &[u8]) -> Self {
        let mut r = Self::new_text(msg);
        r.kind = SpindleResultKind::Error;
        r
    }
    pub(crate) fn new_table() -> Self {
        let mut r = Self::zero();
        r.kind = SpindleResultKind::Table;
        r
    }
    pub(crate) fn add_row(&mut self, row: &[u8]) {
        if self.row_count >= RESULT_MAX_ROWS { return; }
        let n = row.len().min(YARN_OUTPUT_LINE_CAP);
        self.rows[self.row_count][..n].copy_from_slice(&row[..n]);
        self.row_lens[self.row_count] = n;
        self.row_count += 1;
    }
}

fn fmt_u32(val: u32, buf: &mut [u8; 10]) -> &[u8] {
    if val == 0 { buf[0] = b'0'; return &buf[..1]; }
    let mut tmp = [0u8; 10];
    let mut n = 0usize;
    let mut v = val;
    while v > 0 && n < 10 { tmp[n] = b'0' + (v % 10) as u8; v /= 10; n += 1; }
    for i in 0..n { buf[i] = tmp[n - 1 - i]; }
    &buf[..n]
}

unsafe fn spindle_result_render(result: &SpindleResult) {
    serial_println!("[spindle.structured.render] kind={}", result.kind as u8);
    match result.kind {
        SpindleResultKind::Text | SpindleResultKind::Int | SpindleResultKind::Bool => {
            serial_println!("[spindle.structured.result.text]");
            if result.text_len > 0 { yarn_append_output(&result.text[..result.text_len]); }
        }
        SpindleResultKind::Error => {
            serial_println!("[spindle.structured.result.error]");
            if result.text_len > 0 { yarn_append_output(&result.text[..result.text_len]); }
        }
        SpindleResultKind::Table => {
            serial_println!("[spindle.structured.result.table]");
            for i in 0..result.row_count {
                yarn_append_output(&result.rows[i][..result.row_lens[i]]);
            }
        }
    }
}

unsafe fn spindle_cmd_session() -> SpindleResult {
    let mut r = SpindleResult::new_table();
    let idx = SPINDLE_ACTIVE_SESSION.min(SPINDLE_SESSION_COUNT - 1);
    let mut buf0 = [0u8; YARN_OUTPUT_LINE_CAP];
    buf0[..6].copy_from_slice(b"sess: "); buf0[6] = b'0' + idx as u8;
    r.add_row(&buf0[..7]);
    let label = &SPINDLE_SESSIONS[idx].label;
    let llen = label.iter().position(|&b| b == 0).unwrap_or(16).min(YARN_OUTPUT_LINE_CAP - 8);
    let mut buf1 = [0u8; YARN_OUTPUT_LINE_CAP];
    buf1[..7].copy_from_slice(b"label: ");
    buf1[7..7+llen].copy_from_slice(&label[..llen]);
    r.add_row(&buf1[..7+llen]);
    r
}

unsafe fn spindle_cmd_panes() -> SpindleResult {
    let mut r = SpindleResult::new_table();
    let active = SPINDLE_ACTIVE_SESSION.min(SPINDLE_SESSION_COUNT - 1);
    for i in 0..SPINDLE_SESSION_COUNT {
        let mark = if i == active { b'*' } else { b' ' };
        let label = &SPINDLE_SESSIONS[i].label;
        let llen = label.iter().position(|&b| b == 0).unwrap_or(16).min(YARN_OUTPUT_LINE_CAP - 10);
        let mut buf = [0u8; YARN_OUTPUT_LINE_CAP];
        buf[0] = b'['; buf[1] = mark; buf[2] = b']';
        buf[3] = b' '; buf[4] = b'S'; buf[5] = b'0' + i as u8;
        buf[6] = b':'; buf[7] = b' ';
        buf[8..8+llen].copy_from_slice(&label[..llen]);
        r.add_row(&buf[..8+llen]);
    }
    r
}

unsafe fn spindle_cmd_history() -> SpindleResult {
    let yarn = &YARN;
    if yarn.history_count == 0 { return SpindleResult::new_text(b"No history."); }
    let mut r = SpindleResult::new_table();
    let start = if yarn.history_count > RESULT_MAX_ROWS { yarn.history_count - RESULT_MAX_ROWS } else { 0 };
    for i in start..yarn.history_count.min(start + RESULT_MAX_ROWS) {
        let entry = &yarn.history[i];
        let elen = entry.iter().position(|&b| b == 0).unwrap_or(YARN_CMD_BUF_CAP).min(YARN_OUTPUT_LINE_CAP - 4);
        let mut buf = [0u8; YARN_OUTPUT_LINE_CAP];
        let num = (i - start + 1) as u8;
        buf[0] = b'0' + num / 10; buf[1] = b'0' + num % 10;
        buf[2] = b':'; buf[3] = b' ';
        buf[4..4+elen].copy_from_slice(&entry[..elen]);
        r.add_row(&buf[..4+elen]);
    }
    r
}

unsafe fn spindle_cmd_status() -> SpindleResult {
    let mut r = SpindleResult::new_table();
    let mut nb = [0u8; 10];
    let mut b0 = [0u8; YARN_OUTPUT_LINE_CAP];
    b0[..9].copy_from_slice(b"sessions:"); b0[9] = b' ';
    let ns = fmt_u32(SPINDLE_SESSION_COUNT as u32, &mut nb);
    let nl = ns.len().min(YARN_OUTPUT_LINE_CAP - 10);
    b0[10..10+nl].copy_from_slice(&ns[..nl]);
    r.add_row(&b0[..10+nl]);
    let mut b1 = [0u8; YARN_OUTPUT_LINE_CAP];
    b1[..7].copy_from_slice(b"active:"); b1[7] = b' ';
    b1[8] = b'0' + SPINDLE_ACTIVE_SESSION.min(9) as u8;
    r.add_row(&b1[..9]);
    let mut b2 = [0u8; YARN_OUTPUT_LINE_CAP];
    b2[..8].copy_from_slice(b"history:"); b2[8] = b' ';
    let hn = fmt_u32(YARN.history_count as u32, &mut nb);
    let hl = hn.len().min(YARN_OUTPUT_LINE_CAP - 10);
    b2[9..9+hl].copy_from_slice(&hn[..hl]);
    r.add_row(&b2[..9+hl]);
    r.add_row(if SPINDLE_LAST_CMD_OK { b"last: ok    " } else { b"last: error " });
    r
}

/// Bounded subsequence matcher: every byte of `query` must appear in `candidate` in order.
fn spiderweb_match(query: &[u8], candidate: &[u8]) -> bool {
    if query.is_empty() { return true; }
    let mut qi = 0usize;
    for &b in candidate {
        if b == query[qi] { qi += 1; if qi == query.len() { return true; } }
    }
    false
}

/// Rebuild Spiderweb result list from history or command table against current query.
unsafe fn spiderweb_search() {
    SPIDERWEB_RESULT_COUNT = 0;
    SPIDERWEB_SELECTED = 0;
    let q = &SPIDERWEB_QUERY[..SPIDERWEB_QUERY_LEN];

    match SPIDERWEB_MODE {
        SpiderwebMode::History => {
            // Walk YARN history newest-first.
            let count = YARN.history_count;
            let mut filled = 0usize;
            let mut i = count;
            while i > 0 && filled < SPIDERWEB_RESULT_CAP {
                i -= 1;
                let entry = &YARN.history[i];
                let entry_len = entry.iter().position(|&b| b == 0).unwrap_or(YARN_CMD_BUF_CAP);
                if entry_len == 0 { continue; }
                if spiderweb_match(q, &entry[..entry_len]) {
                    SPIDERWEB_RESULTS[filled] = *entry;
                    SPIDERWEB_RESULT_LENS[filled] = entry_len;
                    filled += 1;
                }
            }
            SPIDERWEB_RESULT_COUNT = filled;
        }
        SpiderwebMode::Command => {
            // Static command table.
            const CMDS: &[&[u8]] = &[
                b"help", b"clear", b"echo", b"about", b"time",
                b"pd", b"scene", b"routes", b"faults",
                b"session", b"panes", b"history", b"status",
            ];
            let mut filled = 0usize;
            for &cmd in CMDS {
                if filled >= SPIDERWEB_RESULT_CAP { break; }
                if spiderweb_match(q, cmd) {
                    let n = cmd.len().min(YARN_CMD_BUF_CAP);
                    SPIDERWEB_RESULTS[filled] = [0u8; YARN_CMD_BUF_CAP];
                    SPIDERWEB_RESULTS[filled][..n].copy_from_slice(&cmd[..n]);
                    SPIDERWEB_RESULT_LENS[filled] = n;
                    filled += 1;
                }
            }
            SPIDERWEB_RESULT_COUNT = filled;
        }
    }
    serial_println!("[spindle.spiderweb.query] len={} results={}", SPIDERWEB_QUERY_LEN, SPIDERWEB_RESULT_COUNT);
}

/// Render Spiderweb overlay: repurposes band rects 1-7 for result items.
/// Rect 0 (header) kept. Query in header text, results as text on bands.
unsafe fn spiderweb_render() {
    let w = SURFACE_0x99_W;
    let h = SURFACE_0x99_H;
    if w == 0 || h == 0 { return; }

    let mode_prefix: &[u8] = match SPIDERWEB_MODE {
        SpiderwebMode::History => b"^R ",
        SpiderwebMode::Command => b"^P ",
    };

    // Draw result bands (rects 1-7): selected=mauve, others=overlay.
    for i in 0..SPIDERWEB_RESULT_CAP {
        let rect_index = (i + 1) as u64; // band slots 1-7
        let row_y = SPINDLE_HEADER_H + (i as u32) * (SPINDLE_ROW_H + SPINDLE_ROW_GAP);
        let color = if i == SPIDERWEB_SELECTED && i < SPIDERWEB_RESULT_COUNT {
            CAT_MAUVE
        } else if i < SPIDERWEB_RESULT_COUNT {
            CAT_OVERLAY2
        } else {
            0x00181825u64 // CAT_MANTLE — empty slot
        };
        pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_SPINDLE,
            ((row_y as u64) << 32) | 0u64,
            (rect_index << 56) | (color << 32) | ((SPINDLE_ROW_H as u64) << 16) | (w as u64));
    }

    // Clear text then render query + results via 0xFB.
    pdx_call(SLOT_DISPLAY, 0xFA, SURFACE_ID_SPINDLE, 0, 0);

    // Pack: mode_prefix + query into header text area.
    let mut buf = [0u8; 40];
    let mut ti = 0usize;
    for &b in mode_prefix { if ti < 40 { buf[ti] = b; ti += 1; } }
    for i in 0..SPIDERWEB_QUERY_LEN { if ti < 40 { buf[ti] = SPIDERWEB_QUERY[i]; ti += 1; } }

    let mut offset = 0usize;
    while offset < ti {
        let chunk = 8.min(ti - offset);
        let mut word: u64 = 0;
        for i in 0..chunk { word |= (buf[offset + i] as u64) << (i * 8); }
        pdx_call(SLOT_DISPLAY, 0xFB, SURFACE_ID_SPINDLE, word,
            (offset as u64) | ((chunk as u64) << 8) | (CAT_PEACH << 32));
        offset += chunk;
    }

    // Render result text in band rows (text row offset = band row offset / char height).
    for i in 0..SPIDERWEB_RESULT_COUNT.min(SPIDERWEB_RESULT_CAP) {
        let text_offset = (mode_prefix.len() + SPIDERWEB_QUERY_LEN + 1) + i * 40;
        // Bounds: limit to avoid overflowing text buffer.
        if text_offset >= 255 { break; }
        let entry_len = SPIDERWEB_RESULT_LENS[i].min(38);
        let entry = &SPIDERWEB_RESULTS[i][..entry_len];
        let text_color = if i == SPIDERWEB_SELECTED { 0x001E1E2Eu64 } else { CAT_TEXT };
        let mut roff = 0usize;
        while roff < entry_len {
            let chunk = 8.min(entry_len - roff);
            let mut word: u64 = 0;
            for j in 0..chunk { word |= (entry[roff + j] as u64) << (j * 8); }
            pdx_call(SLOT_DISPLAY, 0xFB, SURFACE_ID_SPINDLE, word,
                ((text_offset + roff) as u64) | ((chunk as u64) << 8) | (text_color << 32));
            roff += chunk;
        }
    }

    // Cursor: stays at query end position.
    let cursor_y = SPINDLE_HEADER_H
        + SPINDLE_ROW_RECTS as u32 * (SPINDLE_ROW_H + SPINDLE_ROW_GAP)
        + SPINDLE_ROW_GAP;
    let cursor_w = 8u32;
    let cursor_h = SPINDLE_ROW_H;
    let cursor_x = (4u32 + (mode_prefix.len() as u32 + SPIDERWEB_QUERY_LEN as u32) * 8u32)
        .min(w.saturating_sub(cursor_w));
    pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_SPINDLE,
        ((cursor_y as u64) << 32) | (cursor_x as u64),
        (7u64 << 56) | (CAT_PEACH << 32) | ((cursor_h as u64) << 16) | (cursor_w as u64));
}

/// Open Spiderweb overlay in given mode.
pub(crate) unsafe fn spiderweb_open(mode: SpiderwebMode) {
    SPIDERWEB_OPEN = true;
    SPIDERWEB_MODE = mode;
    SPIDERWEB_QUERY = [0u8; SPIDERWEB_QUERY_CAP];
    SPIDERWEB_QUERY_LEN = 0;
    SPIDERWEB_RESULT_COUNT = 0;
    SPIDERWEB_SELECTED = 0;
    spiderweb_search();
    spiderweb_render();
    serial_println!("[spindle.spiderweb.open] mode={}", if mode == SpiderwebMode::History { b'R' } else { b'P' } as char);
}

/// Accept selected Spiderweb result: copy to YARN cmd_buf and close.
unsafe fn spiderweb_accept() {
    if SPIDERWEB_RESULT_COUNT > 0 {
        let sel = SPIDERWEB_SELECTED.min(SPIDERWEB_RESULT_COUNT - 1);
        let len = SPIDERWEB_RESULT_LENS[sel].min(YARN_CMD_BUF_CAP - 1);
        YARN.cmd_buf = [0u8; YARN_CMD_BUF_CAP];
        YARN.cmd_buf[..len].copy_from_slice(&SPIDERWEB_RESULTS[sel][..len]);
        YARN.cmd_len = len;
        SPINDLE_VI_CUR = len; // cursor to end
        serial_println!("[spindle.spiderweb.accept] len={}", len);
    }
    SPIDERWEB_OPEN = false;
}

/// Cancel Spiderweb: close without modifying cmd_buf.
unsafe fn spiderweb_cancel() {
    SPIDERWEB_OPEN = false;
    serial_println!("[spindle.spiderweb.cancel]");
}

/// Route a key event while Spiderweb is open.
pub(crate) unsafe fn spiderweb_handle_key(scancode: u8) {
    match scancode {
        0x1C => { spiderweb_accept(); } // Enter — accept
        0x01 => { spiderweb_cancel(); } // Escape — cancel
        0x0E => { // Backspace — delete from query
            if SPIDERWEB_QUERY_LEN > 0 {
                SPIDERWEB_QUERY_LEN -= 1;
                SPIDERWEB_QUERY[SPIDERWEB_QUERY_LEN] = 0;
                spiderweb_search();
                spiderweb_render();
            }
        }
        // j / down-arrow equivalent: next result
        s if spindle_scan_to_char(s) == Some(b'j') => {
            if SPIDERWEB_SELECTED + 1 < SPIDERWEB_RESULT_COUNT {
                SPIDERWEB_SELECTED += 1;
            }
            spiderweb_render();
        }
        // k / up: prev result
        s if spindle_scan_to_char(s) == Some(b'k') => {
            if SPIDERWEB_SELECTED > 0 { SPIDERWEB_SELECTED -= 1; }
            spiderweb_render();
        }
        _ => { // Any printable: append to query
            if let Some(ch) = spindle_scan_to_char(scancode) {
                if SPIDERWEB_QUERY_LEN < SPIDERWEB_QUERY_CAP - 1 {
                    SPIDERWEB_QUERY[SPIDERWEB_QUERY_LEN] = ch;
                    SPIDERWEB_QUERY_LEN += 1;
                    spiderweb_search();
                    spiderweb_render();
                }
            }
        }
    }
}

pub(crate) fn spindle_scan_to_char(s: u8) -> Option<u8> {
    static ROW1: [u8; 10] = [b'q',b'w',b'e',b'r',b't',b'y',b'u',b'i',b'o',b'p'];
    static ROW2: [u8; 9]  = [b'a',b's',b'd',b'f',b'g',b'h',b'j',b'k',b'l'];
    static ROW3: [u8; 7]  = [b'z',b'x',b'c',b'v',b'b',b'n',b'm'];
    static NUMS: [u8; 10] = [b'1',b'2',b'3',b'4',b'5',b'6',b'7',b'8',b'9',b'0'];
    match s {
        x if x >= 0x10 && x <= 0x19 => Some(ROW1[(x - 0x10) as usize]),
        x if x >= 0x1E && x <= 0x26 => Some(ROW2[(x - 0x1E) as usize]),
        0x2C => Some(b'z'), 0x2D => Some(b'x'), 0x2E => Some(b'c'), 0x2F => Some(b'v'),
        0x30 => Some(b'b'), 0x31 => Some(b'n'), 0x32 => Some(b'm'),
        x if x >= 0x02 && x <= 0x0B => Some(NUMS[(x - 0x02) as usize]),
        0x39 => Some(b' '),
        _ => None,
    }
}

unsafe fn spindle_vi_save_undo() {
    SPINDLE_VI_PREV_BUF[..YARN_CMD_BUF_CAP].copy_from_slice(&YARN.cmd_buf);
    SPINDLE_VI_PREV_LEN = YARN.cmd_len;
}

unsafe fn spindle_vi_undo() {
    YARN.cmd_buf.copy_from_slice(&SPINDLE_VI_PREV_BUF);
    YARN.cmd_len = SPINDLE_VI_PREV_LEN;
    if SPINDLE_VI_CUR > YARN.cmd_len { SPINDLE_VI_CUR = YARN.cmd_len; }
}

unsafe fn spindle_vi_word_fwd() {
    let mut c = SPINDLE_VI_CUR;
    while c < YARN.cmd_len && YARN.cmd_buf[c] != b' ' { c += 1; }
    while c < YARN.cmd_len && YARN.cmd_buf[c] == b' '  { c += 1; }
    SPINDLE_VI_CUR = c;
}

unsafe fn spindle_vi_word_back() {
    let mut c = SPINDLE_VI_CUR;
    while c > 0 && YARN.cmd_buf[c - 1] == b' '  { c -= 1; }
    while c > 0 && YARN.cmd_buf[c - 1] != b' ' { c -= 1; }
    SPINDLE_VI_CUR = c;
}

unsafe fn spindle_vi_word_end() {
    let len = YARN.cmd_len;
    if SPINDLE_VI_CUR >= len { return; }
    let mut c = SPINDLE_VI_CUR + 1;
    while c < len && YARN.cmd_buf[c] == b' '       { c += 1; }
    while c + 1 < len && YARN.cmd_buf[c + 1] != b' ' { c += 1; }
    SPINDLE_VI_CUR = c.min(len.saturating_sub(1));
}

pub(crate) unsafe fn spindle_vi_insert_at(pos: usize, b: u8) {
    if YARN.cmd_len >= YARN_CMD_BUF_CAP - 1 { return; }
    if pos > YARN.cmd_len { return; }
    let mut i = YARN.cmd_len;
    while i > pos { YARN.cmd_buf[i] = YARN.cmd_buf[i - 1]; i -= 1; }
    YARN.cmd_buf[pos] = b;
    YARN.cmd_len += 1;
    SPINDLE_VI_CUR = (pos + 1).min(YARN.cmd_len);
}

pub(crate) unsafe fn spindle_vi_delete_at(pos: usize) {
    if pos >= YARN.cmd_len { return; }
    let mut i = pos;
    while i + 1 < YARN.cmd_len { YARN.cmd_buf[i] = YARN.cmd_buf[i + 1]; i += 1; }
    YARN.cmd_buf[YARN.cmd_len - 1] = 0;
    YARN.cmd_len -= 1;
    if SPINDLE_VI_CUR > YARN.cmd_len { SPINDLE_VI_CUR = YARN.cmd_len; }
}

/// Draft line saved when history navigation begins, restored when navigating
/// back past the newest entry (fish/readline "return to what you were typing").
static mut SPINDLE_HIST_DRAFT_BUF: [u8; YARN_CMD_BUF_CAP] = [0u8; YARN_CMD_BUF_CAP];
static mut SPINDLE_HIST_DRAFT_LEN: usize = 0;

fn spindle_history_entry_len(entry: &[u8; YARN_CMD_BUF_CAP]) -> usize {
    entry.iter().position(|&b| b == 0).unwrap_or(YARN_CMD_BUF_CAP)
}

unsafe fn spindle_history_load(idx: usize) {
    let entry = YARN.history[idx];
    let elen = spindle_history_entry_len(&entry);
    YARN.cmd_buf = entry;
    YARN.cmd_len = elen;
    SPINDLE_VI_CUR = elen;
}

/// Up — recall previous (older) history entry, newest-first.
pub(crate) unsafe fn spindle_history_up() {
    if YARN.history_count == 0 { return; }
    if YARN.history_pos == -1 {
        SPINDLE_HIST_DRAFT_BUF = YARN.cmd_buf;
        SPINDLE_HIST_DRAFT_LEN = YARN.cmd_len;
        YARN.history_pos = YARN.history_count as i64 - 1;
    } else if YARN.history_pos > 0 {
        YARN.history_pos -= 1;
    }
    spindle_history_load(YARN.history_pos as usize);
    serial_println!("[silk-shell.spindle.history.nav] dir=up pos={} len={}", YARN.history_pos, YARN.cmd_len);
}

/// Down — recall next (newer) history entry; past the newest, restore draft.
pub(crate) unsafe fn spindle_history_down() {
    if YARN.history_pos == -1 { return; }
    YARN.history_pos += 1;
    if YARN.history_pos as usize >= YARN.history_count {
        YARN.history_pos = -1;
        YARN.cmd_buf = SPINDLE_HIST_DRAFT_BUF;
        YARN.cmd_len = SPINDLE_HIST_DRAFT_LEN;
        SPINDLE_VI_CUR = YARN.cmd_len;
    } else {
        spindle_history_load(YARN.history_pos as usize);
    }
    serial_println!("[silk-shell.spindle.history.nav] dir=down pos={} len={}", YARN.history_pos, YARN.cmd_len);
}

/// Fish-style ghost autosuggest: newest history entry whose prefix matches
/// the current line, only when the cursor sits at end-of-line. Returns the
/// suffix bytes still needed to complete that entry.
unsafe fn spindle_ghost_suffix() -> Option<([u8; YARN_CMD_BUF_CAP], usize)> {
    let cmd_len = YARN.cmd_len;
    if cmd_len == 0 || cmd_len >= YARN_CMD_BUF_CAP { return None; }
    if SPINDLE_VI_CUR != cmd_len { return None; }
    let prefix = &YARN.cmd_buf[..cmd_len];
    let mut i = YARN.history_count;
    while i > 0 {
        i -= 1;
        let entry = YARN.history[i];
        let elen = spindle_history_entry_len(&entry);
        if elen > cmd_len && &entry[..cmd_len] == prefix {
            let mut suffix = [0u8; YARN_CMD_BUF_CAP];
            let slen = elen - cmd_len;
            suffix[..slen].copy_from_slice(&entry[cmd_len..elen]);
            return Some((suffix, slen));
        }
    }
    None
}

/// Accept the current ghost suggestion (if any) into the live command line.
pub(crate) unsafe fn spindle_ghost_accept() -> bool {
    if let Some((suffix, slen)) = spindle_ghost_suffix() {
        for i in 0..slen {
            spindle_vi_insert_at(YARN.cmd_len, suffix[i]);
        }
        serial_println!("[spindle.ghost.accept] len={}", slen);
        true
    } else {
        false
    }
}

pub(crate) unsafe fn spindle_vi_normal_key(scancode: u8) {
    if SPINDLE_VI_PENDING_D {
        SPINDLE_VI_PENDING_D = false;
        if spindle_scan_to_char(scancode) == Some(b'd') {
            spindle_vi_save_undo();
            YARN.cmd_buf = [0u8; YARN_CMD_BUF_CAP];
            YARN.cmd_len = 0;
            SPINDLE_VI_CUR = 0;
            serial_println!("[spindle.line.edit.ok] op=dd");
            serial_println!("[spindle.line.cursor] pos=0 len=0");
        }
        return;
    }
    match scancode {
        0x0E => { // Backspace in normal = cursor left (h)
            if SPINDLE_VI_CUR > 0 { SPINDLE_VI_CUR -= 1; }
            serial_println!("[spindle.line.cursor] pos={} len={}", SPINDLE_VI_CUR, YARN.cmd_len);
        }
        _ => match spindle_scan_to_char(scancode) {
            Some(b'h') => { if SPINDLE_VI_CUR > 0 { SPINDLE_VI_CUR -= 1; }                   serial_println!("[spindle.line.cursor] pos={} len={}", SPINDLE_VI_CUR, YARN.cmd_len);  }
            Some(b'l') => { if SPINDLE_VI_CUR < YARN.cmd_len { SPINDLE_VI_CUR += 1; }        serial_println!("[spindle.line.cursor] pos={} len={}", SPINDLE_VI_CUR, YARN.cmd_len);  }
            Some(b'0') => { SPINDLE_VI_CUR = 0;                                               serial_println!("[spindle.line.cursor] pos=0 len={}", YARN.cmd_len); serial_println!("[spindle.line.edit.ok] op=home");  }
            Some(b'w') => { spindle_vi_word_fwd();  serial_println!("[spindle.line.cursor] pos={} len={}", SPINDLE_VI_CUR, YARN.cmd_len); serial_println!("[spindle.line.edit.ok] op=word_fwd");   }
            Some(b'b') => { spindle_vi_word_back(); serial_println!("[spindle.line.cursor] pos={} len={}", SPINDLE_VI_CUR, YARN.cmd_len); serial_println!("[spindle.line.edit.ok] op=word_back");  }
            Some(b'e') => { spindle_vi_word_end();  serial_println!("[spindle.line.cursor] pos={} len={}", SPINDLE_VI_CUR, YARN.cmd_len); serial_println!("[spindle.line.edit.ok] op=word_end");   }
            Some(b'i') => { SPINDLE_VI_NORMAL = false; serial_println!("[spindle.vi.mode] mode=insert");  }
            Some(b'a') => { if SPINDLE_VI_CUR < YARN.cmd_len { SPINDLE_VI_CUR += 1; } SPINDLE_VI_NORMAL = false; serial_println!("[spindle.vi.mode] mode=insert cursor={}", SPINDLE_VI_CUR);  }
            Some(b'd') => { SPINDLE_VI_PENDING_D = true; }
            Some(b'u') => { spindle_vi_undo(); serial_println!("[spindle.line.edit.ok] op=undo len={}", YARN.cmd_len); serial_println!("[spindle.line.cursor] pos={} len={}", SPINDLE_VI_CUR, YARN.cmd_len);  }
            _ => {}
        }
    }
}

pub(crate) unsafe fn spindle_dispatch() {
    let yarn = &mut YARN;
    let cmd = yarn.cmd_buf;
    let len = yarn.cmd_len;
    if len == 0 {
        return;
    }
    // Save to history.
    if yarn.history_count < YARN_HISTORY_CAP {
        yarn.history[yarn.history_count] = cmd;
        yarn.history_count += 1;
    } else {
        // Shift history.
        for i in 1..YARN_HISTORY_CAP {
            yarn.history[i - 1] = yarn.history[i];
        }
        yarn.history[YARN_HISTORY_CAP - 1] = cmd;
    }
    yarn.history_pos = -1;

    // Echo command to output.
    let mut echo_buf = [0u8; YARN_OUTPUT_LINE_CAP];
    if len > 0 {
        let copy_len = len.min(YARN_OUTPUT_LINE_CAP - 1);
        echo_buf[..copy_len].copy_from_slice(&cmd[..copy_len]);
    }
    yarn_append_output(&echo_buf[..len.min(YARN_OUTPUT_LINE_CAP - 1)]);

    // Match first whitespace-delimited token.
    let args = trim_ascii(&cmd[..len]);
    let first_space = args.iter().position(|&b| b == b' ').unwrap_or(args.len());
    let token = &args[..first_space];
    let rest = if first_space < args.len() { &args[first_space + 1..] } else { &[] };

    serial_println!("[spindle.structured.dispatch] cmd={:?}", token);
    SPINDLE_LAST_CMD_OK = match token {
        b"help"    => { yarn_cmd_help();                                   true }
        b"clear"   => { yarn_cmd_clear();                                  true }
        b"echo"    => { yarn_cmd_echo(rest);                               true }
        b"about"   => { yarn_cmd_about();                                  true }
        b"time"    => { yarn_cmd_time();                                   true }
        b"pd"      => { yarn_cmd_pd();                                     true }
        b"scene"   => { yarn_cmd_scene();                                  true }
        b"routes"  => { yarn_cmd_routes();                                 true }
        b"faults"  => { yarn_cmd_faults();                                 true }
        b"session" => { let r = spindle_cmd_session(); spindle_result_render(&r); true }
        b"panes"   => { let r = spindle_cmd_panes();   spindle_result_render(&r); true }
        b"history" => { let r = spindle_cmd_history(); spindle_result_render(&r); true }
        b"status"  => { let r = spindle_cmd_status();  spindle_result_render(&r); true }
        _ => {
            let r = SpindleResult::new_error(b"Unknown command. Type 'help'.");
            spindle_result_render(&r);
            false
        }
    };
    serial_println!("[spindle.stargate.segment] kind=status ok={}", SPINDLE_LAST_CMD_OK as u8);
    serial_println!("[spindle.stargate.status] ok={} sess={}", SPINDLE_LAST_CMD_OK as u8, SPINDLE_ACTIVE_SESSION);

    // Clear command buffer after dispatch.
    yarn.cmd_buf = [0u8; YARN_CMD_BUF_CAP];
    yarn.cmd_len = 0;
    SPINDLE_VI_CUR = 0;
    SPINDLE_VI_NORMAL = false; // return to insert mode for next command
    SPINDLE_VI_PENDING_D = false;

}


// ── Spindle session save/load/switch ─────────────────────────────────────────

/// Save live YARN + vi state into SPINDLE_SESSIONS[idx].
/// Scrollback is trimmed to SESSION_SB_LINES newest lines.
unsafe fn spindle_session_save(idx: usize) {
    if idx >= SPINDLE_SESSION_COUNT { return; }
    let s = &mut SPINDLE_SESSIONS[idx];
    let yarn = &YARN;
    s.cmd_buf = yarn.cmd_buf;
    s.cmd_len = yarn.cmd_len;
    s.vi_normal = SPINDLE_VI_NORMAL;
    s.vi_cur = SPINDLE_VI_CUR;
    s.vi_pending_d = SPINDLE_VI_PENDING_D;
    s.vi_prev_buf = SPINDLE_VI_PREV_BUF;
    s.vi_prev_len = SPINDLE_VI_PREV_LEN;
    s.output_lines = [[0u8; YARN_OUTPUT_LINE_CAP]; YARN_OUTPUT_LINES];
    for i in 0..YARN_OUTPUT_LINES { s.output_lines[i] = yarn.output_lines[i]; }
    s.output_count = yarn.output_count;
    // Copy newest SESSION_SB_LINES lines from the 1024-line ring.
    let total = yarn.sb_total as usize;
    let src_lines = total.min(SPINDLE_SB_LINES);
    let keep = src_lines.min(SESSION_SB_LINES);
    s.sb_ring = [[0u8; SPINDLE_SB_LINE_CAP]; SESSION_SB_LINES];
    for i in 0..keep {
        let src_idx = (yarn.sb_write + SPINDLE_SB_LINES - src_lines + i) % SPINDLE_SB_LINES;
        s.sb_ring[i] = yarn.sb_ring[src_idx];
    }
    s.sb_write = keep % SESSION_SB_LINES;
    s.sb_total = keep as u32;
    s.history = yarn.history;
    s.history_count = yarn.history_count;
    s.history_pos = yarn.history_pos;
    serial_println!("[spindle.session.save] idx={} cmd_len={} sb_total={}", idx, s.cmd_len, s.sb_total);
}

/// Load SPINDLE_SESSIONS[idx] into live YARN + vi state.
unsafe fn spindle_session_load(idx: usize) {
    if idx >= SPINDLE_SESSION_COUNT { return; }
    let s = &SPINDLE_SESSIONS[idx];
    let yarn = &mut YARN;
    yarn.cmd_buf = s.cmd_buf;
    yarn.cmd_len = s.cmd_len;
    SPINDLE_VI_NORMAL = s.vi_normal;
    SPINDLE_VI_CUR = s.vi_cur;
    SPINDLE_VI_PENDING_D = s.vi_pending_d;
    SPINDLE_VI_PREV_BUF = s.vi_prev_buf;
    SPINDLE_VI_PREV_LEN = s.vi_prev_len;
    for i in 0..YARN_OUTPUT_LINES { yarn.output_lines[i] = s.output_lines[i]; }
    yarn.output_count = s.output_count;
    // Expand saved ring into the 1024-line YARN ring.
    yarn.sb_ring = [[0u8; SPINDLE_SB_LINE_CAP]; SPINDLE_SB_LINES];
    let n = (s.sb_total as usize).min(SESSION_SB_LINES);
    for i in 0..n {
        let src_idx = (s.sb_write + SESSION_SB_LINES - n + i) % SESSION_SB_LINES;
        yarn.sb_ring[i] = s.sb_ring[src_idx];
    }
    yarn.sb_write = n % SPINDLE_SB_LINES;
    yarn.sb_total = n as u32;
    yarn.sb_offset = 0;
    yarn.history = s.history;
    yarn.history_count = s.history_count;
    yarn.history_pos = s.history_pos;
    serial_println!("[spindle.session.load] idx={} cmd_len={} sb_total={}", idx, yarn.cmd_len, yarn.sb_total);
}

/// Save current session, advance to next, load it, then re-render.
pub(crate) unsafe fn spindle_session_switch() {
    let prev = SPINDLE_ACTIVE_SESSION;
    spindle_session_save(prev);
    let next = (prev + 1) % SPINDLE_SESSION_COUNT;
    SPINDLE_ACTIVE_SESSION = next;
    spindle_session_load(next);
    serial_println!("[spindle.session.pane.switch] from={} to={}", prev, next);
    serial_println!("[spindle.session.active] idx={}", next);
    serial_println!("[spindle.session.pane.independent] prev={} next={}", prev, next);
    serial_println!("[spindle.session.render] idx={}", SPINDLE_ACTIVE_SESSION);
}
