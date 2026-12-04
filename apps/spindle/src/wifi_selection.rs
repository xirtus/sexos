//! Boot reconnect policy. Selection never guesses an SSID from a hidden BSSID.

/// Prefer an identified 5 GHz network, then signal, then saved-network order.
pub(crate) fn better_known(
    previous: Option<(bool, i8, usize)>, candidate: (bool, i8, usize),
) -> bool {
    let Some((old_five, old_rssi, old_known)) = previous else { return true };
    let (five, rssi, known) = candidate;
    (five, rssi, core::cmp::Reverse(known))
        > (old_five, old_rssi, core::cmp::Reverse(old_known))
}

/// One extra scan may reveal the name of a hidden 5 GHz AP. The later join
/// still requires an explicit SSID match from a beacon or probe response.
pub(crate) fn retry_hidden_five(
    best_present: bool, best_five: bool, best_security: u8,
    hidden_security_mask: u8, already_retried: bool,
) -> bool {
    !already_retried && best_present && !best_five && best_security < 8
        && hidden_security_mask & (1 << best_security) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_five_ghz_beats_stronger_two_ghz() {
        assert!(better_known(Some((false, -48, 0)), (true, -74, 1)));
        assert!(!better_known(Some((true, -74, 1)), (false, -48, 0)));
        assert!(better_known(Some((true, -74, 1)), (true, -70, 2)));
        assert!(better_known(Some((true, -70, 2)), (true, -70, 0)));
    }

    #[test]
    fn hidden_five_ghz_gets_one_scan_not_an_inferred_join() {
        let transition = 1 << 3;
        assert!(retry_hidden_five(true, false, 3, transition, false));
        assert!(!retry_hidden_five(true, false, 3, transition, true));
        assert!(!retry_hidden_five(true, true, 3, transition, false));
        assert!(!retry_hidden_five(true, false, 1, transition, false));
        assert!(!retry_hidden_five(false, false, 3, transition, false));
    }
}
