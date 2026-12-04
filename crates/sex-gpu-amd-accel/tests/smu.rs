// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Drives the PMFW mailbox against a simulated SMU 14.0.1 that answers after a
//! few polls, can be busy, and refuses messages it does not know.
use std::collections::{HashMap, VecDeque};
use sex_gpu_amd_accel::psp::Delay;
use sex_gpu_amd_accel::smu::{self, reg, Msg, Smu, Version};
use sex_gpu_amd_accel::{Error, Mmio, Segments};

const MP1: Segments = Segments([0x16000, 0, 0, 0, 0, 0]);
fn at(dword: u32) -> u32 { MP1.reg(0, dword) }

struct Clock(u64);
impl Delay for Clock { fn delay_us(&mut self, us: u32) { self.0 += us as u64; } }

struct Pmfw {
    regs: HashMap<u32, u32>,
    /// Polls of the response register before an answer appears.
    latency: u32,
    pending: Option<(u32, u32)>,
    countdown: u32,
    busy: u32,
    log: Vec<(u32, u32)>,
    /// Scripted answers for the next messages (code, result).
    script: VecDeque<(u32, u32)>,
    gfxclk: (u32, u32),
}

impl Pmfw {
    fn new() -> Pmfw {
        let mut regs = HashMap::new();
        regs.insert(at(reg::RESP), smu::resp::OK); // boot handshake answered
        Pmfw { regs, latency: 3, pending: None, countdown: 0, busy: 0, log: vec![], script: VecDeque::new(), gfxclk: (600, 2900) }
    }
    fn answer(&mut self, msg: u32, arg: u32) -> (u32, u32) {
        if let Some(a) = self.script.pop_front() { return a; }
        if self.busy > 0 { self.busy -= 1; return (smu::resp::BUSY, arg); }
        match msg {
            0x01 => (smu::resp::OK, arg),
            0x02 => (smu::resp::OK, 0x0064_5D00), // program 0, 100.93.0
            0x03 => (smu::resp::OK, 0x0000_0007),
            0x12 => (smu::resp::OK, if arg == 0 { 0xDEAD_BEEF } else { 0x0000_00A5 }),
            0x1B => { if arg < self.gfxclk.0 { (smu::resp::REJECTED_PREREQ, arg) } else { self.gfxclk.1 = arg; (smu::resp::OK, 0) } }
            0x1C => { if arg > self.gfxclk.1 { (smu::resp::REJECTED_PREREQ, arg) } else { self.gfxclk.0 = arg; (smu::resp::OK, 0) } }
            0x04..=0x3A => (smu::resp::OK, 0),
            _ => (smu::resp::UNKNOWN_CMD, arg),
        }
    }
}

impl Mmio for Pmfw {
    fn read(&mut self, off: u32) -> u32 {
        if off == at(reg::RESP) {
            if let Some((msg, arg)) = self.pending {
                if self.countdown == 0 {
                    self.pending = None;
                    let (code, out) = self.answer(msg, arg);
                    self.regs.insert(at(reg::ARG), out);
                    self.regs.insert(off, code);
                } else {
                    self.countdown -= 1;
                }
            }
        }
        *self.regs.get(&off).unwrap_or(&0)
    }
    fn write(&mut self, off: u32, v: u32) {
        self.regs.insert(off, v);
        if off == at(reg::MSG) {
            assert_eq!(self.regs[&at(reg::RESP)], 0, "message sent without clearing the response");
            let arg = self.regs[&at(reg::ARG)];
            self.log.push((v, arg));
            self.pending = Some((v, arg));
            self.countdown = self.latency;
        }
    }
}

#[test]
fn messages_and_answers() {
    let mut p = Pmfw::new();
    let mut c = Clock(0);
    let mut s = Smu::new(MP1);
    s.test(&mut p, &mut c).unwrap();
    assert_eq!(s.pmfw_version(&mut p, &mut c).unwrap(), Version { program: 0, major: 100, minor: 93, debug: 0 });
    assert_eq!(s.driver_if_version(&mut p, &mut c).unwrap(), 7);
    assert_eq!(s.enabled_features(&mut p, &mut c).unwrap(), 0xA5_DEAD_BEEF);
    s.power_up_gfx_by_imu(&mut p, &mut c).unwrap();
    s.gfx_off(&mut p, &mut c, false).unwrap();
    s.vcn_power(&mut p, &mut c, 0, true).unwrap();
    s.set_driver_table(&mut p, &mut c, 0x1_2340_0000).unwrap();
    assert_eq!(p.log, vec![
        (0x01, 0), (0x02, 0), (0x03, 0), (0x12, 0), (0x12, 1),
        (0x16, smu::IMU_GFXOFF_ENABLE), (0x1A, 0), (0x07, 0), (0x22, 0),
        (0x0D, 1), (0x0E, 0x2340_0000),
    ]);
    assert!(c.0 > 0, "polls wait between reads");
}

#[test]
fn busy_is_retried_errors_are_not() {
    let mut p = Pmfw::new();
    let mut c = Clock(0);
    let mut s = Smu::new(MP1);
    // Like Linux: BUSY is an error unless retries are asked for.
    p.busy = 1;
    assert_eq!(s.gfx_off(&mut p, &mut c, true), Err(Error::Smu { msg: Msg::AllowGfxOff as u32, resp: smu::resp::BUSY }));
    s.busy_retries = 8;
    p.busy = 3;
    s.gfx_off(&mut p, &mut c, true).unwrap();
    assert_eq!(p.log.len(), 5, "one refused, then three BUSY answers and OK");

    p.busy = 20;
    assert_eq!(s.gfx_off(&mut p, &mut c, true), Err(Error::Smu { msg: Msg::AllowGfxOff as u32, resp: smu::resp::BUSY }));
    p.busy = 0;

    p.script.push_back((smu::resp::UNKNOWN_CMD, 0));
    assert_eq!(s.send(&mut p, &mut c, Msg::EnableLSdma, 0), Err(Error::Smu { msg: 0x34, resp: 0xFE }));
    p.script.push_back((smu::resp::FAILED, 0));
    assert_eq!(s.prepare_for_unload(&mut p, &mut c), Err(Error::Smu { msg: 0x0C, resp: 0xFF }));
}

#[test]
fn clock_range_order_and_refusals() {
    let mut p = Pmfw::new();
    let mut c = Clock(0);
    let mut s = Smu::new(MP1);
    assert_eq!(s.gfx_clock_range(&mut p, &mut c, Some(2000), Some(1000)), Err(Error::BadArgument));
    assert!(p.log.is_empty());
    // Raising the floor above the old ceiling works because the ceiling goes first.
    s.gfx_clock_range(&mut p, &mut c, Some(2000), Some(2500)).unwrap();
    assert_eq!(p.gfxclk, (2000, 2500));
    assert_eq!(s.gfx_clock_range(&mut p, &mut c, None, Some(1500)), Err(Error::Smu { msg: 0x1B, resp: 0xFD }));
    // Lowering both bounds under the old floor goes floor-first.
    s.gfx_clock_range(&mut p, &mut c, Some(600), Some(1500)).unwrap();
    assert_eq!(p.gfxclk, (600, 1500));
    assert_eq!(s.vcn_power(&mut p, &mut c, 2, true), Err(Error::BadArgument));
}

#[test]
fn a_dead_mailbox_times_out() {
    let mut p = Pmfw::new();
    let mut c = Clock(0);
    let mut s = Smu::new(MP1);
    s.polls = 40;
    // Right after driver load the response may read 0: the first message
    // goes without the pre-poll (as Linux does).
    p.regs.insert(at(reg::RESP), 0);
    s.test(&mut p, &mut c).unwrap();
    assert_eq!(p.log.len(), 1);
    // Later, a previous message without an answer stops the next one.
    p.regs.insert(at(reg::RESP), 0);
    assert_eq!(s.test(&mut p, &mut c), Err(Error::Timeout(at(reg::RESP))));
    assert_eq!(p.log.len(), 1);
    // PMFW takes the message but never answers.
    p.regs.insert(at(reg::RESP), smu::resp::OK);
    p.latency = 1000;
    assert_eq!(s.test(&mut p, &mut c), Err(Error::Timeout(at(reg::RESP))));
    assert_eq!(p.log.len(), 2);
}

#[test]
fn an_answer_outside_the_protocol_marks_pmfw_hung() {
    let mut p = Pmfw::new();
    let mut c = Clock(0);
    let mut s = Smu::new(MP1);
    p.script.push_back((0xFB, 0)); // debug-end, not a message answer
    assert_eq!(s.test(&mut p, &mut c), Err(Error::Smu { msg: 1, resp: 0xFB }));
    assert!(s.is_hung());
    assert!(s.test(&mut p, &mut c).is_err());
    assert_eq!(p.log.len(), 1, "nothing more is sent to a hung PMFW");
}
