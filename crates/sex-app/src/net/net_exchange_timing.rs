// SPDX-License-Identifier: GPL-3.0-only
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ExchangePhase { Up, Dns, Connect, Tls, Send, Receive }
/// Wall-clock phase durations include time yielded to other exchanges. They identify
/// the slow stage of a request without claiming that stage used the CPU throughout.
pub(crate) struct ExchangeTiming {
    phase: ExchangePhase, phase_at: u64,
    pub(crate) up: u64, pub(crate) dns: u64, pub(crate) connect: u64, pub(crate) tls: u64, pub(crate) send: u64,
    first_byte_at: Option<u64>, receive_at: Option<u64>, pub(crate) retries: u32,
}
impl ExchangeTiming {
    pub(crate) fn new(phase: ExchangePhase, now: u64) -> Self {
        Self { phase, phase_at: now, up: 0, dns: 0, connect: 0, tls: 0,
            send: 0, first_byte_at: None, receive_at: None, retries: 0 }
    }
    pub(crate) fn enter(&mut self, next: ExchangePhase, now: u64) {
        if self.phase == next { return; }
        let elapsed = now.saturating_sub(self.phase_at);
        match self.phase {
            ExchangePhase::Up => self.up = self.up.saturating_add(elapsed),
            ExchangePhase::Dns => self.dns = self.dns.saturating_add(elapsed),
            ExchangePhase::Connect => self.connect = self.connect.saturating_add(elapsed),
            ExchangePhase::Tls => self.tls = self.tls.saturating_add(elapsed),
            ExchangePhase::Send => self.send = self.send.saturating_add(elapsed),
            ExchangePhase::Receive => {},
        }
        self.phase = next;
        self.phase_at = now;
        if next == ExchangePhase::Receive { self.receive_at = Some(now); }
    }
    pub(crate) fn first_byte(&mut self, now: u64) {
        if self.first_byte_at.is_none() { self.first_byte_at = Some(now); }
    }
    pub(crate) fn first_byte_wait(&self) -> u64 {
        self.first_byte_at.zip(self.receive_at).map_or(0, |(first, sent)| first.saturating_sub(sent))
    }
    pub(crate) fn body_time(&self, now: u64) -> u64 {
        self.first_byte_at.map_or(0, |first| now.saturating_sub(first))
    }
}
#[cfg(test)]
mod exchange_timing_tests {
    use super::{ExchangePhase, ExchangeTiming};

    #[test]
    fn phase_and_transfer_times_are_independent() {
        let mut t = ExchangeTiming::new(ExchangePhase::Up, 100);
        t.enter(ExchangePhase::Dns, 103);
        t.enter(ExchangePhase::Dns, 109); // A poll within the same stage is not a new stage.
        t.enter(ExchangePhase::Connect, 113);
        t.enter(ExchangePhase::Tls, 120);
        t.enter(ExchangePhase::Send, 131);
        t.enter(ExchangePhase::Receive, 134);
        t.first_byte(149);
        t.first_byte(151); // Later body reads do not move the first-byte mark.
        assert_eq!((t.up, t.dns, t.connect, t.tls, t.send), (3, 10, 7, 11, 3));
        assert_eq!(t.first_byte_wait(), 15);
        assert_eq!(t.body_time(180), 31);
    }

    #[test]
    fn kept_flow_retry_accumulates_setup_and_has_no_phantom_first_byte() {
        let mut t = ExchangeTiming::new(ExchangePhase::Send, 10);
        t.enter(ExchangePhase::Receive, 12);
        t.enter(ExchangePhase::Up, 16);
        t.retries += 1;
        t.enter(ExchangePhase::Connect, 18);
        t.enter(ExchangePhase::Send, 23);
        t.enter(ExchangePhase::Receive, 25);
        assert_eq!((t.retries, t.up, t.connect, t.send), (1, 2, 5, 4));
        assert_eq!((t.first_byte_wait(), t.body_time(30)), (0, 0));
        t.first_byte(29);
        assert_eq!(t.first_byte_wait(), 4);
    }
}
