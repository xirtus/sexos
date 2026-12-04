// SPDX-License-Identifier: GPL-3.0-only

pub const CONTROLS_IDLE_MS: u64 = 5_000;

pub const fn controls_visible(
    fullscreen: bool,
    paused: bool,
    ended: bool,
    now: u64,
    visible_until: u64,
) -> bool {
    fullscreen && (paused || ended || now < visible_until)
}
