/// Boot-log progress for one outbound Tether session, across its TCP connections.
pub(super) struct Replay {
    confirmed: usize,
    pub(super) start: usize,
    pub(super) header_len: usize,
    pub(super) filled: usize,
    checked_at: u64,
}

impl Replay {
    pub(super) const NEW: Self = Self {
        confirmed: 0,
        start: 0,
        header_len: 0,
        filled: 0,
        checked_at: 0,
    };

    /// Discard connection-local progress and keep the last confirmed boot offset.
    pub(super) fn reconnect(&mut self) {
        self.start = self.confirmed;
        self.header_len = 0;
        self.filled = self.start;
        self.checked_at = 0;
    }

    pub(super) fn checkpoint_due(&self, sent: u64, interval: u64) -> bool {
        self.filled > self.confirmed && sent - self.checked_at >= interval
    }

    pub(super) fn checkpoint(&mut self, sent: u64, queued: Option<usize>) {
        self.checked_at = sent;
        if let Some(queued) = queued {
            // SEND replies count bytes accepted by sexnet, including bytes still in
            // its TCP queue. Ignore framing and never advance beyond the boot log.
            let acked = sent.saturating_sub(queued as u64).saturating_sub(self.header_len as u64);
            let offset = self.start.saturating_add(acked as usize).min(self.filled);
            self.confirmed = self.confirmed.max(offset);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Replay;

    #[test]
    fn reconnect_replays_unsent_and_unacknowledged_boot_bytes() {
        let mut replay = Replay::NEW;
        replay.header_len = 40;
        replay.filled = 24_576;
        assert!(replay.checkpoint_due(16_040, 4_096));
        replay.checkpoint(16_040, Some(2_000));
        assert!(!replay.checkpoint_due(16_040, 4_096));
        replay.reconnect();
        assert_eq!(replay.start, 14_000);
        replay.header_len = 90;
        replay.filled = 40_000;
        replay.checkpoint(16_090, Some(410));
        replay.reconnect();
        assert_eq!(replay.start, 29_590);
    }

    #[test]
    fn repeated_16_kib_drops_cover_a_500_kib_head() {
        let boot_len = 500 * 1024;
        let mut replay = Replay::NEW;
        let mut covered = 0;
        let mut connections = 0;
        while covered < boot_len {
            assert!(connections < 40);
            assert!(replay.start <= covered);
            replay.header_len = 100;
            replay.filled = (replay.start + 24 * 1024).min(boot_len);
            let sent = (replay.filled - replay.start).min(16 * 1024);
            // At the last checkpoint, 256 bytes were still in the TCP queue.
            replay.checkpoint((replay.header_len + sent) as u64, Some(256));
            covered = replay.start + sent;
            replay.reconnect();
            connections += 1;
        }
        assert_eq!(covered, boot_len);
        assert!(connections > 30);
    }

    #[test]
    fn uncertain_delivery_and_framing_do_not_advance_the_cursor() {
        let mut replay = Replay::NEW;
        replay.header_len = 40;
        replay.filled = 10_000;
        replay.checkpoint(8_000, None);
        replay.checkpoint(4_000, Some(4_050)); // a prior SEND reply was lost
        replay.checkpoint(4_000, Some(3_980)); // only part of the header was acknowledged
        replay.reconnect();
        assert_eq!(replay.start, 0);
        replay.header_len = 90;
        replay.filled = 10_000;
        replay.checkpoint(40_000, Some(0)); // includes scrollback
        assert!(!replay.checkpoint_due(50_000, 4_096));
        replay.reconnect();
        assert_eq!(replay.start, 10_000);
        replay = Replay::NEW;
        assert_eq!(replay.start, 0);
    }
}
