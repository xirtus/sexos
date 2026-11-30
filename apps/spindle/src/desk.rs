// SPDX-License-Identifier: GPL-3.0-only
//! Whorl's desk (`sex_pdx::console_relay::CONSOLE_ASK`): Spindle hands Whorl a line it
//! cannot run itself (`tether`, `update`, `pkg`, `wifi` and the other system commands),
//! through Files. Shell wakes Whorl (`OP_CONSOLE_WAKE`); Whorl takes the line, runs it as
//! if typed here, and sends the lines it printed back until the command goes quiet, then
//! says it ended. One line at a time; Files keeps who asked and gives the output to them.

use crate::fs_commands::{self, Client, FS};
use crate::Scrollback;
use sex_pdx::console_relay as c;
use sex_pdx::fs as w;

/// A command is done once it printed nothing for this long and nothing it started is busy.
const QUIET_MS: u64 = 1_500;
/// A command that keeps talking is cut off from the desk after this long (it goes on here).
const LONGEST_MS: u64 = 600_000;
/// Output sent per step.
const CHUNK: usize = 4096;

fn fs() -> &'static mut Client { unsafe { &mut *core::ptr::addr_of_mut!(FS) } }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Idle, Asking, Running, Sending, Ending }

pub struct Desk {
    wake: bool,
    phase: Phase,
    /// The scrollback line (absolute number) the next output starts at.
    next_line: u32,
    began: u64,
    last_output: u64,
    code: u32,
    out: [u8; CHUNK],
    out_len: usize,
}

pub static mut DESK: Desk = Desk { wake: false, phase: Phase::Idle, next_line: 0, began: 0, last_output: 0, code: 0, out: [0; CHUNK], out_len: 0 };

impl Desk {
    /// Shell says a line is waiting.
    pub fn wake(&mut self) { self.wake = true; }
    /// Whorl should keep stepping rather than sleep until a message.
    pub fn busy(&self) -> bool { self.wake || self.phase != Phase::Idle }

    /// One step. `files_free`: nothing else of Whorl's uses Files now; `settled`: nothing a
    /// command started is still working. `run` runs a line as if typed, true if known.
    pub fn step(&mut self, sb: &mut Scrollback, files_free: bool, settled: bool, now: u64, run: impl FnOnce(&[u8], &mut Scrollback) -> bool) -> bool {
        // An answer to the desk request in flight.
        if let Some((status, value)) = unsafe { (*core::ptr::addr_of_mut!(fs_commands::DESK_REPLY)).take() } {
            return self.answered(status, value, sb, now, run);
        }
        if !files_free || fs().busy() { return false; }
        match self.phase {
            Phase::Idle if self.wake => {
                self.wake = false;
                if fs().start_desk(c::DESK_NEXT, &[]) { self.phase = Phase::Asking; }
            }
            Phase::Running => {
                if self.gather(sb) {
                    self.last_output = now;
                    if fs().start_desk(c::DESK_OUT, &self.out[..self.out_len]) { self.phase = Phase::Sending; }
                } else {
                    let quiet = now.saturating_sub(self.last_output) >= QUIET_MS && settled;
                    if quiet || now.saturating_sub(self.began) >= LONGEST_MS {
                        if fs().start_desk_value(c::DESK_DONE, self.code as u64) { self.phase = Phase::Ending; }
                    }
                }
            }
            _ => {}
        }
        false
    }

    /// Adds the lines printed since the last send to what waits to go (after anything the
    /// desk did not take yet); true if something waits. Lines the ring already dropped
    /// are skipped.
    fn gather(&mut self, sb: &Scrollback) -> bool {
        let total = sb.total_lines;
        let oldest = total.saturating_sub(crate::MAX_SCROLLBACK as u32);
        if self.next_line < oldest { self.next_line = oldest; }
        while self.next_line < total {
            let back = (total - self.next_line) as usize;
            let ring = (sb.write_pos + crate::MAX_SCROLLBACK - back) % crate::MAX_SCROLLBACK;
            let text = sb.get(ring);
            if self.out_len + text.len() + 1 > self.out.len() { break; }
            self.out[self.out_len..self.out_len + text.len()].copy_from_slice(text);
            self.out[self.out_len + text.len()] = b'\n';
            self.out_len += text.len() + 1;
            self.next_line += 1;
        }
        self.out_len > 0
    }

    fn answered(&mut self, status: u8, value: u32, sb: &mut Scrollback, now: u64, run: impl FnOnce(&[u8], &mut Scrollback) -> bool) -> bool {
        match self.phase {
            Phase::Asking => {
                self.phase = Phase::Idle;
                let n = value as usize;
                if status != w::OK || n == 0 || n > c::DESK_LINE_BYTES { return false; }
                let mut line = [0u8; c::DESK_LINE_BYTES];
                if !Client::desk_bytes(&mut line[..n]) { return false; }
                let line = &line[..n];
                let mut shown = [0u8; crate::MAX_LINE_BYTES];
                let prefix = b"spindle> ";
                let m = (prefix.len() + n).min(shown.len());
                shown[..prefix.len()].copy_from_slice(prefix);
                shown[prefix.len()..m].copy_from_slice(&line[..m - prefix.len()]);
                sb.push(&shown[..m]);
                self.next_line = sb.total_lines;
                self.began = now;
                self.last_output = now;
                let known = run(line, sb);
                if !known { sb.push(b"Whorl does not know that command."); }
                self.code = if known { 0 } else { 127 };
                self.phase = Phase::Running;
                sex_pdx::serial_record!("[whorl.desk.run] len={} known={}", n, known as u8);
                true
            }
            Phase::Sending => {
                if status != w::OK { self.phase = Phase::Idle; return false; }
                let taken = (value as usize).min(self.out_len);
                if taken < self.out_len {
                    // The desk is full: what it did not take goes again next step.
                    self.out.copy_within(taken..self.out_len, 0);
                    self.out_len -= taken;
                    self.phase = Phase::Running;
                    return false;
                }
                self.out_len = 0;
                self.phase = Phase::Running;
                false
            }
            Phase::Ending => {
                self.phase = Phase::Idle;
                sex_pdx::serial_record!("[whorl.desk.done] code={} ms={}", self.code, now.saturating_sub(self.began));
                false
            }
            _ => false,
        }
    }
}
