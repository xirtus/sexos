// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Tatami's pointer settings on the wire: `cargo test -p sex-pdx --test pointer_settings`.
use sex_pdx::pointer_settings::*;


    #[test]
    fn round_trips_and_rejects_noise() {
        let s = Settings { trackpad_speed: 14, trackpad_accel: 0, scroll_speed: 3, mouse_speed: 20, natural_scroll: false, tap_to_click: true, gestures: false };
        assert_eq!(Settings::decode(s.encode()), Some(s));
        assert_eq!(Settings::decode(Settings::DEFAULT.encode()), Some(Settings::DEFAULT));
        assert_eq!(Settings::decode(0), None);
        assert_eq!(Settings::decode(Settings::DEFAULT.encode() & !0xff), None, "speed 0");
        assert_eq!(Settings::decode(Settings::DEFAULT.encode() | 1 << 40), None);
    }

    #[test]
    fn mouse_gain_keeps_remainders() {
        let mut g = MouseGain::new();
        assert_eq!(g.scale(10, 7, -3), (7, -3));
        let sum: i32 = (0..10).map(|_| g.scale(5, 1, 0).0 as i32).sum();
        assert_eq!(sum, 5);
        assert_eq!(g.scale(20, 3, -3), (6, -6));
    }
