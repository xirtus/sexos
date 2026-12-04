// SPDX-License-Identifier: GPL-3.0-only

// A sink can assert HPD before RM reports the route connected. Allow two
// additional checks on the existing 250 ms sampling cadence for that plug.
const RETRIES: u8 = 2;

#[derive(Default)]
pub(crate) struct HdmiProbe {
    remaining: u8,
}

impl HdmiProbe {
    pub(crate) fn take(&mut self, first: bool, hpd: Option<bool>, plugged: bool) -> bool {
        if hpd != Some(true) {
            self.remaining = 0;
            return first;
        }
        if first || plugged {
            self.remaining = RETRIES;
            return true;
        }
        if self.remaining == 0 {
            return false;
        }
        self.remaining -= 1;
        true
    }

    pub(crate) fn complete(&mut self, disconnected: bool) {
        if !disconnected {
            self.remaining = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::HdmiProbe;

    #[test]
    fn detached_baseline_and_late_plug() {
        let mut probe = HdmiProbe::default();
        assert!(probe.take(true, Some(false), false));
        probe.complete(true);
        assert!(!probe.take(false, Some(false), false));

        assert!(probe.take(false, Some(true), true));
        probe.complete(true);
        assert!(probe.take(false, Some(true), false));
        probe.complete(false);
        assert!(!probe.take(false, Some(true), false));
    }

    #[test]
    fn plug_on_first_sample_has_one_retry_budget() {
        for plugged in [true, false] {
            let mut probe = HdmiProbe::default();
            assert!(probe.take(true, Some(true), plugged));
            for _ in 0..2 {
                probe.complete(true);
                assert!(probe.take(false, Some(true), false));
            }
            probe.complete(true);
            assert!(!probe.take(false, Some(true), false));
        }
    }

    #[test]
    fn inactive_or_invalid_hpd_cancels_retries_until_next_plug() {
        for hpd in [Some(false), None] {
            let mut probe = HdmiProbe::default();
            assert!(probe.take(false, Some(true), true));
            probe.complete(true);
            assert!(!probe.take(false, hpd, false));
            assert!(!probe.take(false, Some(true), false));
            assert!(probe.take(false, Some(true), true));
        }
    }

    #[test]
    fn unknown_baseline_does_not_retry() {
        let mut probe = HdmiProbe::default();
        assert!(probe.take(true, None, false));
        probe.complete(true);
        assert!(!probe.take(false, None, false));
    }
}
