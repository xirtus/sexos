// SPDX-License-Identifier: GPL-3.0-only
//! Consoles attached to terminals (`sex_pdx::console_relay`): per terminal row and slot
//! (a tab or pane), the run it started, the window's size and the run's terminal mode.
//! The byte rings come from a pool shared by every slot: no more runs than there are
//! program rows can be attached at once, so there are only that many ring pairs, the
//! same memory as one pair per row. Files only moves bytes; Shell starts the run, and
//! only for the terminal that prepared it.
//!
//! Any program's slot may also hold a pipe run (`console_relay::pipe_prepare`): a child
//! of its own whose stdin, stdout and stderr it handed over, with an environment and a
//! working folder. Then the slot also keeps a stderr ring and the environment block, and
//! the child's working folder becomes a grant of the child's when Shell binds it.
//!
//! A terminal's run can also outlive its window as a yarn (`console_relay::DETACH`): its
//! relay moves out of the terminal's row into the yarns, with the rings, and the run goes
//! on writing into an output ring that keeps its newest bytes. A terminal adopts it into
//! one of its slots later, in the same window or another (`ADOPT`). Relay ids past the
//! terminals' (`RELAYS_N` on) are the yarns'.

use sex_pdx::console_relay as c;
use sex_pdx::fs as w;
use sex_pdx::memory_region::{QUERY_VIEW, READ, WRITE};

const ROWS: usize = sex_pdx::app_catalog::count(sex_pdx::app_catalog::App::Program);
/// One relay per terminal row and slot: relay `k * SLOTS + slot`.
const RELAYS_N: usize = ROWS * c::SLOTS;
const _: () = assert!(ROWS <= 64);

struct Relay {
    state: u8,
    /// The attached run: its program row, target and task.
    child: Option<(usize, u32, u32)>,
    code: u32,
    interrupt: bool,
    hung_up: bool,
    mode: u8,
    /// The terminal's window, kept across the slot's runs.
    size: c::Size,
    /// The ring pair it holds from PREPARE until RELEASE.
    rings: Option<usize>,
    /// A pipe run's stdio word (`console_relay::stdio`); None for a terminal's run.
    pipe: Option<u8>,
    /// Streams the starter stopped reading (`CLOSE_READ`): bit 0 stdout, bit 1 stderr.
    deaf: u8,
    /// The relay that prepared its run, while that run is still to be bound and the
    /// relay moved (a yarn, or a terminal that adopted the yarn): Shell binds it here.
    origin: Option<usize>,
}
impl Relay {
    const fn new() -> Relay { Relay { state: c::NONE, child: None, code: 0, interrupt: false, hung_up: false, mode: 0, size: c::Size { cols: 0, rows: 0, changes: 0 }, rings: None, pipe: None, deaf: 0, origin: None } }
}
struct Rings {
    input: c::Ring<{ c::INPUT_BYTES }>,
    output: c::Ring<{ c::OUTPUT_BYTES }>,
    /// A pipe run's stderr, its environment block and working folder (`@/absolute/path`,
    /// or `/path` from the folder it shares with its starter).
    error: c::Ring<{ c::ERROR_BYTES }>,
    /// From the heap, for as long as the run is prepared or runs: most runs hand over
    /// little, a build tool's compiler up to `c::ENV_BYTES`.
    env: alloc::vec::Vec<u8>,
    cwd: [u8; w::PATH_BYTES + 1],
    cwd_len: usize,
}
impl Rings {
    const fn new() -> Rings { Rings { input: c::Ring::new(), output: c::Ring::new(), error: c::Ring::new(), env: alloc::vec::Vec::new(), cwd: [0; w::PATH_BYTES + 1], cwd_len: 0 } }
    fn clear(&mut self) { self.input.clear(); self.output.clear(); self.error.clear(); self.env = alloc::vec::Vec::new(); self.cwd_len = 0; }
}
static mut RELAYS: [Relay; RELAYS_N] = [const { Relay::new() }; RELAYS_N];
static mut RINGS: [Rings; ROWS] = [const { Rings::new() }; ROWS];
static mut POOL: c::Pool<ROWS> = c::Pool::new();
/// Runs that went on without their window: no more than there are program rows.
static mut YARNS: [Relay; ROWS] = [const { Relay::new() }; ROWS];
/// Each yarn's name (0: the place is free), label, and when it left its window (ticks).
#[derive(Clone, Copy)]
struct YarnMeta { name: u32, label: [u8; c::LABEL_BYTES], label_len: u8, since: u64 }
static mut META: [YarnMeta; ROWS] = [YarnMeta { name: 0, label: [0; c::LABEL_BYTES], label_len: 0, since: 0 }; ROWS];
static mut NEXT_YARN: u32 = 0;
/// How long a yarn's run may take to start before it counts as never started.
const START_TICKS: u64 = 20_000;
fn relays() -> &'static mut [Relay; RELAYS_N] { unsafe { &mut *core::ptr::addr_of_mut!(RELAYS) } }
fn meta(y: usize) -> &'static mut YarnMeta { unsafe { &mut (*core::ptr::addr_of_mut!(META))[y] } }
/// Relay `id`: a terminal's slot below `RELAYS_N`, yarn `id - RELAYS_N` from there.
fn relay(id: usize) -> &'static mut Relay {
    if id < RELAYS_N { &mut relays()[id] } else { unsafe { &mut (*core::ptr::addr_of_mut!(YARNS))[id - RELAYS_N] } }
}
/// Every relay id, terminals' first.
fn all() -> core::ops::Range<usize> { 0..RELAYS_N + ROWS }
/// The yarn named `name`, as a relay id.
fn yarn_named(name: u32) -> Option<usize> { (name != 0).then(|| (0..ROWS).find(|y| meta(*y).name == name).map(|y| RELAYS_N + y)).flatten() }
/// Where the run relay `id` prepared is now: a run that left it before Shell bound it
/// (as a yarn, perhaps adopted since) is older than one prepared there after, so Shell
/// binds (or fails) it first.
fn moved_from(id: usize) -> usize {
    all().find(|j| { let r = relay(*j); r.state == c::STARTING && r.origin == Some(id) }).unwrap_or(id)
}
fn rings(i: usize) -> &'static mut Rings { unsafe { &mut (*core::ptr::addr_of_mut!(RINGS))[i] } }
fn pool() -> &'static mut c::Pool<ROWS> { unsafe { &mut *core::ptr::addr_of_mut!(POOL) } }

/// The relay of terminal row `k`'s `slot`.
pub fn relay_id(k: usize, slot: usize) -> usize { k * c::SLOTS + slot.min(c::SLOTS - 1) }

/// Forget relay `id`'s run and give back its rings; its size stays.
fn reset(id: usize) {
    let r = relay(id);
    if let Some(i) = r.rings.take() { pool().give(i); }
    let size = r.size;
    *r = Relay::new();
    r.size = size;
    if id >= RELAYS_N { meta(id - RELAYS_N).name = 0; }
}
/// The program row whose folder relay `id`'s pipe run shares (`c::SHARE_FOLDER`): the
/// row that prepared it.
pub fn shares_folder_of(id: usize) -> Option<usize> {
    let r = relays().get(id)?;
    r.pipe.filter(|word| word & c::SHARE_FOLDER != 0 && r.rings.is_some()).map(|_| id / c::SLOTS)
}
/// The working folder of relay `id`'s run is inside the folder it shares, `root`: the
/// run is told it as a path from that folder (`/sub/dir`, or nothing for the folder
/// itself), the way it names every other file there. True if it was.
pub fn cwd_in_shared(id: usize, root: &[u8]) -> bool {
    let Some(i) = relays().get(id).and_then(|r| r.rings) else { return false };
    let ring = rings(i);
    let Some(rest) = ring.cwd[..ring.cwd_len].strip_prefix(b"@").and_then(|abs| abs.strip_prefix(root)) else { return false };
    if !(rest.is_empty() || rest[0] == b'/') { return false; }
    let (at, n) = (ring.cwd_len - rest.len(), rest.len());
    ring.cwd.copy_within(at..at + n, 0);
    ring.cwd_len = n;
    true
}

/// Whether relay `id` may prepare a run: none is attached to it now (`PENDING` if one
/// is), and a ring pair is free (`UNAVAILABLE` if none is, even after taking back the
/// pairs of runs that ended and were never released).
pub fn may_prepare(id: usize) -> Result<(), u8> {
    let r = &mut relays()[id];
    refresh(r);
    if !matches!(r.state, c::NONE | c::ENDED | c::STARTING) { return Err(w::PENDING); }
    if r.rings.is_some() || pool().free() > 0 { return Ok(()); }
    // Ended runs whose terminal never released them hold pairs: the oldest output is
    // the least wanted, but any ended run will do. A pipe run's output not yet read is
    // its starter's data, as a file would be: it is taken last, and never while unread.
    // An ended yarn's last output is the person's to read: it goes after those, the
    // oldest first.
    let unread = |r: &Relay| r.pipe.is_some() && r.rings.is_some_and(|i| !rings(i).output.is_empty() || !rings(i).error.is_empty());
    let ended = |r: &Relay| r.state == c::ENDED && r.rings.is_some();
    let idle = relays().iter().position(|r| ended(r) && r.pipe.is_none())
        .or_else(|| relays().iter().position(|r| ended(r) && !unread(r)))
        .or_else(|| (RELAYS_N..RELAYS_N + ROWS).filter(|y| { refresh(relay(*y)); ended(relay(*y)) }).min_by_key(|y| meta(y - RELAYS_N).name));
    match idle { Some(other) => { reset(other); Ok(()) } None => Err(w::UNAVAILABLE) }
}
/// Relay `id` prepared a run: the next one Shell binds for it is attached. `pipe` is
/// a pipe run's stdio word.
pub fn prepared(id: usize, pipe: Option<u8>) {
    reset(id);
    let r = &mut relays()[id];
    r.rings = pool().take();
    if let Some(i) = r.rings { rings(i).clear(); }
    r.state = c::STARTING;
    r.pipe = pipe;
}
/// The working folder relay `id`'s pipe run gets, `@/absolute/path`, if its starter set one.
pub fn cwd_grant(id: usize) -> Option<&'static [u8]> {
    let r = &relays()[id];
    let i = r.rings.filter(|_| r.pipe.is_some())?;
    let ring = rings(i);
    (ring.cwd_len > 0).then(|| &ring.cwd[..ring.cwd_len])
}
/// Shell bound program row `index` as `target`'s `task`; `launcher` is the relay that
/// prepared it, if one did. A row bound again is no longer anyone's attached run, nor
/// the terminal it was: that terminal's slots are forgotten.
pub fn bound(launcher: Option<usize>, index: usize, target: u32, task: u32) {
    for r in all().map(relay) {
        if r.child.is_some_and(|(i, ..)| i == index) && r.state == c::RUNNING { r.state = c::ENDED; r.code = c::CRASHED; r.child = None; }
    }
    // A terminal that ran in this row is gone with its slots (it cannot be the launcher).
    for slot in 0..c::SLOTS { reset(relay_id(index, slot)); relays()[relay_id(index, slot)].size = c::Size::default(); }
    let Some(id) = launcher else { return };
    let id = moved_from(id);
    let r = relay(id);
    r.origin = None;
    r.child = Some((index, target, task));
    r.state = c::RUNNING;
    match r.pipe {
        Some(word) => sex_pdx::serial_record!("[files.pipe.attached] starter_row={} slot={} target={} task={} stdio={:#x}", id / c::SLOTS, id % c::SLOTS, target, task, word),
        None if id >= RELAYS_N => sex_pdx::serial_record!("[files.yarn.started] yarn={} target={} task={}", meta(id - RELAYS_N).name, target, task),
        None => sex_pdx::serial_record!("[files.console.attached] terminal_row={} slot={} target={} task={}", id / c::SLOTS, id % c::SLOTS, target, task),
    }
}
/// The run relay `id` prepared could not be loaded.
pub fn not_started(id: usize) {
    let r = relay(moved_from(id));
    if r.state == c::STARTING { r.state = c::ENDED; r.code = c::NOT_STARTED; }
}
/// A run that went away without saying how it ended.
fn refresh(r: &mut Relay) {
    if r.state != c::RUNNING { return; }
    let Some((_, target, task)) = r.child else { return };
    if !crate::fs_service::live_run(target, task) { r.state = c::ENDED; r.code = c::CRASHED; }
}
/// The relay whose attached run is program row `k`.
fn terminal_of(k: usize) -> Option<usize> {
    all().find(|id| { let r = relay(*id); r.state == c::RUNNING && r.child.is_some_and(|(i, ..)| i == k) })
}
/// A yarn's state as YARNS reports it: a run that never started in time never will.
fn yarn_record(y: usize) -> c::Yarn {
    let (m, r) = (meta(y), relay(RELAYS_N + y));
    refresh(r);
    if r.state == c::STARTING && sex_pdx::get_ticks().saturating_sub(m.since) > START_TICKS { r.state = c::ENDED; r.code = c::NOT_STARTED; }
    c::Yarn { name: m.name, state: r.state, code: r.code, target: r.child.map_or(0, |(_, t, _)| t), label: m.label, label_len: m.label_len }
}

/// The console's desk (`console_relay::CONSOLE_ASK`): one line at a time that a terminal
/// holding `+launch` hands to the system console (Whorl) to run with its own authority,
/// and the output it sends back.
struct Desk {
    /// The asking terminal's relay, while a line is waiting, running or not yet collected.
    asker: Option<usize>,
    state: u8,
    code: u32,
    line: [u8; c::DESK_LINE_BYTES],
    line_len: usize,
    output: c::Ring<{ c::DESK_OUTPUT_BYTES }>,
    /// When the asker last asked or collected (ticks): a line left longer goes.
    touched: u64,
}
static mut DESK: Desk = Desk { asker: None, state: c::NONE, code: 0, line: [0; c::DESK_LINE_BYTES], line_len: 0, output: c::Ring::new(), touched: 0 };
fn desk() -> &'static mut Desk { unsafe { &mut *core::ptr::addr_of_mut!(DESK) } }

/// A terminal's desk request for its relay `id`.
fn desk_ask(id: usize, op: u64, r: w::Request, data: &mut [u8]) -> u64 {
    let d = desk();
    let now = sex_pdx::get_ticks();
    if d.asker.is_some_and(|a| a != id) && now.saturating_sub(d.touched) > c::DESK_STALE_MS {
        sex_pdx::serial_record!("[files.desk.stale] asker={} state={}", d.asker.unwrap_or(0), d.state);
        d.asker = None;
    }
    if op == c::CONSOLE_ASK {
        if d.asker.is_some_and(|a| a != id) { return w::reply(r.seq, w::PENDING, 0); }
        let n = r.length as usize;
        if n == 0 || n > c::DESK_LINE_BYTES || n > data.len() { return w::reply(r.seq, w::INVALID, 0); }
        d.line[..n].copy_from_slice(&data[..n]);
        d.line_len = n;
        d.asker = Some(id);
        d.state = c::STARTING;
        d.code = 0;
        d.output.clear();
        d.touched = now;
        sex_pdx::serial_record!("[files.desk.ask] terminal_row={} slot={} bytes={}", id / c::SLOTS, id % c::SLOTS, n);
        return w::reply(r.seq, w::OK, 0);
    }
    let want = (r.length as usize).min(data.len());
    if want < c::DESK_STATUS_BYTES { return w::reply(r.seq, w::INVALID, 0); }
    data[..c::DESK_STATUS_BYTES].fill(0);
    if d.asker != Some(id) { data[0] = c::NONE; return w::reply(r.seq, w::OK, 0); }
    d.touched = now;
    let n = d.output.pop(&mut data[c::DESK_STATUS_BYTES..want]);
    data[0] = d.state;
    data[4..8].copy_from_slice(&d.code.to_le_bytes());
    // Ended and all collected: the desk is free.
    if d.state == c::ENDED && d.output.is_empty() { d.asker = None; d.state = c::NONE; }
    w::reply(r.seq, w::OK, n as u32)
}

/// The console's own desk requests (DESK_NEXT, DESK_OUT, DESK_DONE). `slot` is its region.
pub fn console_desk(r: w::Request, slot: u64) -> u64 {
    let Ok(view) = sex_pdx::memory_region_view(slot, 0, w::REGION_BYTES as u64, QUERY_VIEW | READ | WRITE) else { return w::reply(r.seq, w::IO, 0) };
    let region = unsafe { core::slice::from_raw_parts_mut(view.virtual_address as *mut u8, w::REGION_BYTES) };
    let data = &mut region[w::PATH_BYTES..w::CACHE_AT];
    let d = desk();
    match r.offset {
        c::DESK_NEXT => {
            if d.state != c::STARTING || d.asker.is_none() { return w::reply(r.seq, w::OK, 0); }
            let n = d.line_len.min(data.len());
            data[..n].copy_from_slice(&d.line[..n]);
            d.state = c::RUNNING;
            w::reply(r.seq, w::OK, n as u32)
        }
        c::DESK_OUT => {
            if d.state != c::RUNNING { return w::reply(r.seq, w::NOT_FOUND, 0); }
            let n = (r.length as usize).min(data.len());
            w::reply(r.seq, w::OK, d.output.push(&data[..n]) as u32)
        }
        c::DESK_DONE => {
            if d.state != c::RUNNING { return w::reply(r.seq, w::NOT_FOUND, 0); }
            d.state = c::ENDED;
            d.code = r.length as u32;
            sex_pdx::serial_record!("[files.desk.done] code={}", d.code as i32);
            // Nobody waits for it any more: free at once.
            if d.asker.is_none() { d.state = c::NONE; }
            w::reply(r.seq, w::OK, 0)
        }
        _ => w::reply(r.seq, w::DENIED, 0),
    }
}

/// One request from program row `k` (`launcher`: it holds `+launch`). `slot` is its region.
/// `remote`: the row is the system Tether's, which may hand lines to the console desk and
/// nothing else a launcher may, and never a line `console_relay::remote_refused` names.
/// `confine` spells a path the row names as the absolute path of a folder it holds that
/// exists, with no space in it (SET_CWD).
pub fn handle(k: usize, launcher: bool, remote: bool, r: w::Request, slot: u64, confine: impl FnOnce(&[u8], &mut [u8; w::PATH_BYTES]) -> Option<usize>) -> u64 {
    let Ok(view) = sex_pdx::memory_region_view(slot, 0, w::REGION_BYTES as u64, QUERY_VIEW | READ | WRITE) else { return w::reply(r.seq, w::IO, 0) };
    let region = unsafe { core::slice::from_raw_parts_mut(view.virtual_address as *mut u8, w::REGION_BYTES) };
    let data = &mut region[w::PATH_BYTES..w::CACHE_AT];
    let want = (r.length as usize).min(data.len());
    let Some((op, at)) = c::split(r.offset) else { return w::reply(r.seq, w::INVALID, 0) };
    match op {
        c::ATTACHED | c::WRITE | c::READ | c::EXIT | c::SIZE | c::SET_MODE | c::POLL | c::WRITE_ERR | c::ENV if at == 0 => {
            let Some(t) = terminal_of(k) else { return w::reply(r.seq, w::UNSUPPORTED, 0) };
            let detached = t >= RELAYS_N;
            let relay = self::relay(t);
            let Some(ri) = relay.rings else { return w::reply(r.seq, w::UNSUPPORTED, 0) };
            let ring = rings(ri);
            match op {
                c::ATTACHED => w::reply(r.seq, w::OK, relay.pipe.map_or(0, |word| c::PIPE_RUN | word as u32)),
                c::WRITE => {
                    if core::mem::take(&mut relay.interrupt) { return w::reply(r.seq, c::INTERRUPTED, 0); }
                    if relay.deaf & 1 != 0 { return w::reply(r.seq, c::HUNG_UP, 0); }
                    // No window: the oldest output makes room, and the run goes on.
                    if detached { ring.output.push_over(&data[..want]); return w::reply(r.seq, w::OK, want as u32); }
                    w::reply(r.seq, w::OK, ring.output.push(&data[..want]) as u32)
                }
                c::WRITE_ERR => {
                    if relay.pipe.is_none() { return w::reply(r.seq, w::UNSUPPORTED, 0); }
                    if relay.deaf & 2 != 0 { return w::reply(r.seq, c::HUNG_UP, 0); }
                    w::reply(r.seq, w::OK, ring.error.push(&data[..want]) as u32)
                }
                c::ENV => {
                    if relay.pipe.is_none() { return w::reply(r.seq, w::UNSUPPORTED, 0); }
                    let n = c::env_block(&ring.cwd[..ring.cwd_len], &ring.env, r.length as usize, data);
                    w::reply(r.seq, w::OK, n as u32)
                }
                c::READ => {
                    if core::mem::take(&mut relay.interrupt) { return w::reply(r.seq, c::INTERRUPTED, 0); }
                    let n = ring.input.pop(&mut data[..want]);
                    if n == 0 && relay.hung_up { return w::reply(r.seq, c::HUNG_UP, 0); }
                    w::reply(r.seq, w::OK, n as u32)
                }
                c::POLL => {
                    if core::mem::take(&mut relay.interrupt) { return w::reply(r.seq, c::INTERRUPTED, 0); }
                    if ring.input.is_empty() && relay.hung_up { return w::reply(r.seq, c::HUNG_UP, 0); }
                    w::reply(r.seq, w::OK, ring.input.len() as u32)
                }
                c::SIZE => {
                    if data.len() < c::SIZE_BYTES { return w::reply(r.seq, w::INVALID, 0); }
                    relay.size.encode(data);
                    w::reply(r.seq, w::OK, c::SIZE_BYTES as u32)
                }
                c::SET_MODE => {
                    if r.length > c::MODES as u64 { return w::reply(r.seq, w::INVALID, 0); }
                    let before = core::mem::replace(&mut relay.mode, r.length as u8);
                    if before != relay.mode && !detached { sex_pdx::serial_record!("[files.console.mode] terminal_row={} slot={} mode={}", t / c::SLOTS, t % c::SLOTS, relay.mode); }
                    w::reply(r.seq, w::OK, before as u32)
                }
                _ => {
                    relay.state = c::ENDED;
                    relay.code = r.length as u32 & 0xFFFF;
                    w::reply(r.seq, w::OK, 0)
                }
            }
        }
        c::CONSOLE_ASK | c::CONSOLE_TAKE => {
            if !launcher && !remote { return w::reply(r.seq, w::DENIED, 0); }
            if !launcher && op == c::CONSOLE_ASK && c::remote_refused(&data[..want]) {
                sex_pdx::serial_record!("[files.desk.remote.refused] row={} bytes={}", k, want);
                return w::reply(r.seq, w::DENIED, 0);
            }
            if !launcher { sex_pdx::serial_record!("[files.desk.remote] row={} op={}", k, op); }
            desk_ask(relay_id(k, at), op, r, data)
        }
        c::DETACH | c::ADOPT | c::YARNS | c::YARN_STOP => {
            if !launcher { return w::reply(r.seq, w::DENIED, 0); }
            yarn_op(k, op, at, r, data)
        }
        c::PUT | c::TAKE | c::INTERRUPT | c::HANG_UP | c::RELEASE | c::SET_SIZE | c::TAKE_ERR | c::SET_ENV | c::SET_CWD | c::CLOSE_READ => {
            let id = relay_id(k, at);
            let relay = &mut relays()[id];
            // A terminal's slots are the terminal grant's; a pipe run's slot is its
            // starter's, whoever that is (only row `k` names row `k`'s slots).
            let pipe = relay.pipe.is_some() && relay.rings.is_some();
            if !(launcher || pipe) { return w::reply(r.seq, w::DENIED, 0); }
            if matches!(op, c::TAKE_ERR | c::SET_ENV | c::SET_CWD | c::CLOSE_READ) && !pipe { return w::reply(r.seq, w::NOT_FOUND, 0); }
            refresh(relay);
            match op {
                c::PUT => {
                    let Some(ri) = relay.rings.filter(|_| matches!(relay.state, c::RUNNING | c::STARTING)) else { return w::reply(r.seq, w::NOT_FOUND, 0) };
                    w::reply(r.seq, w::OK, rings(ri).input.push(&data[..want]) as u32)
                }
                c::TAKE | c::TAKE_ERR => {
                    let room = want.saturating_sub(c::STATUS_BYTES);
                    let out = &mut data[c::STATUS_BYTES..c::STATUS_BYTES + room];
                    let n = match relay.rings {
                        Some(ri) if op == c::TAKE_ERR => rings(ri).error.pop(out),
                        Some(ri) => rings(ri).output.pop(out),
                        None => 0,
                    };
                    let (target, task) = relay.child.map_or((0, 0), |(_, t, task)| (t, task));
                    c::Status { state: relay.state, mode: relay.mode, code: relay.code, target, task }.encode(data);
                    w::reply(r.seq, w::OK, n as u32)
                }
                c::INTERRUPT => { relay.interrupt = true; w::reply(r.seq, w::OK, 0) }
                c::HANG_UP => { relay.hung_up = true; w::reply(r.seq, w::OK, 0) }
                c::CLOSE_READ => {
                    relay.deaf |= r.length as u8 & 3;
                    // Nobody reads what is waiting: it goes, so the ring does not hold the run back.
                    if let Some(ri) = relay.rings {
                        if r.length & 1 != 0 { rings(ri).output.clear(); }
                        if r.length & 2 != 0 { rings(ri).error.clear(); }
                    }
                    w::reply(r.seq, w::OK, 0)
                }
                c::SET_ENV | c::SET_CWD => {
                    if relay.state != c::STARTING { return w::reply(r.seq, w::PENDING, 0); }
                    let Some(ri) = relay.rings else { return w::reply(r.seq, w::NOT_FOUND, 0) };
                    let ring = rings(ri);
                    if op == c::SET_ENV {
                        let n = r.length as usize;
                        if n > data.len() || ring.env.len() + n > c::ENV_BYTES { return w::reply(r.seq, w::INVALID, 0); }
                        if ring.env.try_reserve_exact(n).is_err() { return w::reply(r.seq, w::NO_SPACE, 0); }
                        ring.env.extend_from_slice(&data[..n]);
                        return w::reply(r.seq, w::OK, ring.env.len() as u32);
                    }
                    let n = (r.length as usize).min(w::PATH_BYTES);
                    let mut asked = [0u8; w::PATH_BYTES];
                    asked[..n].copy_from_slice(&data[..n]);
                    let mut abs = [0u8; w::PATH_BYTES];
                    let Some(len) = confine(&asked[..n], &mut abs) else { return w::reply(r.seq, w::NAME, 0) };
                    if abs[..len].iter().any(|b| *b == b' ' || *b == 0) { return w::reply(r.seq, w::NAME, 0); }
                    ring.cwd[0] = b'@';
                    ring.cwd[1..1 + len].copy_from_slice(&abs[..len]);
                    ring.cwd_len = 1 + len;
                    sex_pdx::serial_record!("[files.pipe.cwd] starter_row={} slot={} cwd=@{}", k, at, core::str::from_utf8(&abs[..len]).unwrap_or("?"));
                    w::reply(r.seq, w::OK, 0)
                }
                c::SET_SIZE => {
                    let Some((cols, rows)) = c::split_size(r.length) else { return w::reply(r.seq, w::INVALID, 0) };
                    relay.size.set(cols, rows);
                    w::reply(r.seq, w::OK, 0)
                }
                _ => {
                    if relay.state == c::RUNNING { return w::reply(r.seq, w::PENDING, 0); }
                    reset(id);
                    w::reply(r.seq, w::OK, 0)
                }
            }
        }
        _ => w::reply(r.seq, w::DENIED, 0),
    }
}

/// A terminal's yarn requests (`console_relay::DETACH` and the rest) for its `slot`.
fn yarn_op(k: usize, op: u64, slot: usize, r: w::Request, data: &mut [u8]) -> u64 {
    let id = relay_id(k, slot);
    match op {
        c::DETACH => {
            let here = relay(id);
            refresh(here);
            if here.pipe.is_some() || !matches!(here.state, c::RUNNING | c::STARTING) { return w::reply(r.seq, w::NOT_FOUND, 0); }
            let Some((dump, label)) = c::split_detach(r.length) else { return w::reply(r.seq, w::INVALID, 0) };
            if label + dump + c::OUTPUT_BYTES > data.len() { return w::reply(r.seq, w::INVALID, 0); }
            let Some(y) = (0..ROWS).find(|y| meta(*y).name == 0) else { return w::reply(r.seq, w::UNAVAILABLE, 0) };
            let name = unsafe { NEXT_YARN = NEXT_YARN % 0xFFFF_FFFE + 1; NEXT_YARN };
            let mut moved = core::mem::replace(here, Relay::new());
            here.size = moved.size;
            // The screen it left first, then what the terminal had not taken yet.
            if let Some(ri) = moved.rings {
                let out = &mut rings(ri).output;
                let pending = out.pop(&mut data[label + dump..label + dump + c::OUTPUT_BYTES]);
                out.push_over(&data[label..label + dump + pending]);
            }
            moved.interrupt = false;
            if moved.state == c::STARTING && moved.origin.is_none() { moved.origin = Some(id); }
            let m = meta(y);
            m.label[..label].copy_from_slice(&data[..label]);
            m.label_len = label as u8;
            *m = YarnMeta { name, since: sex_pdx::get_ticks(), ..*m };
            *relay(RELAYS_N + y) = moved;
            sex_pdx::serial_record!("[files.yarn.detached] terminal_row={} slot={} yarn={} dump={}", k, slot, name, dump);
            w::reply(r.seq, w::OK, name)
        }
        c::ADOPT => {
            let here = relay(id);
            refresh(here);
            if matches!(here.state, c::RUNNING | c::STARTING) { return w::reply(r.seq, w::PENDING, 0); }
            let Some(y) = yarn_named(r.length as u32) else { return w::reply(r.seq, w::NOT_FOUND, 0) };
            reset(id);
            let size = relay(id).size;
            let mut moved = core::mem::replace(relay(y), Relay::new());
            meta(y - RELAYS_N).name = 0;
            // The run hears of its new window's size as of any resize.
            if size.known() { moved.size.set(size.cols, size.rows); }
            *relay(id) = moved;
            sex_pdx::serial_record!("[files.yarn.adopted] terminal_row={} slot={} yarn={}", k, slot, r.length);
            w::reply(r.seq, w::OK, 0)
        }
        c::YARNS => {
            let room = (r.length as usize).min(data.len()) / c::YARN_BYTES;
            let mut n = 0;
            for y in (0..ROWS).filter(|y| meta(*y).name != 0) {
                if n == room { break; }
                yarn_record(y).encode(&mut data[n * c::YARN_BYTES..]);
                n += 1;
            }
            w::reply(r.seq, w::OK, n as u32)
        }
        _ => {
            let Some(y) = yarn_named(r.length as u32) else { return w::reply(r.seq, w::NOT_FOUND, 0) };
            let record = yarn_record(y - RELAYS_N);
            let t = relay(y);
            if matches!(t.state, c::RUNNING | c::STARTING) { t.interrupt = true; t.hung_up = true; }
            else { reset(y); }
            sex_pdx::serial_record!("[files.yarn.stop] yarn={} state={}", r.length, record.state);
            w::reply(r.seq, w::OK, record.target)
        }
    }
}
