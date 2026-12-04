// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Full-screen program windows (games): no title bar, no SilkBar, the program's
//! pixels edge to edge.
//!
//! 1. Program to Shell, [`OP_FULLSCREEN`]: `arg0` = [`ENTER`] or [`LEAVE`]. Shell takes
//!    it only from the program that owns the window, answers by telling the program
//!    its pixel area is the whole screen (the usual resize event), and leaves full
//!    screen again when the program asks, goes away, or closes.
//! 2. Shell to Display, [`OP_DISPLAY_FULLSCREEN`]: `arg0` = the surface shown full
//!    screen (0: none), `arg1` = its program row's domain. Shell names it only while
//!    that window has focus; switching away (Alt+Tab, Super) shows the desktop again
//!    and switching back brings full screen back. Display takes it only from Shell.
//!
//! Display then shows that program's newest page across the screen (centred on black
//! when smaller), with only the window switcher, the Super panel, the lock screen,
//! the pointer and the recording marker drawn over it.

/// Program to Shell.
pub const OP_FULLSCREEN: u64 = 0x265;
/// Shell to Display.
pub const OP_DISPLAY_FULLSCREEN: u64 = 0x266;
pub const ENTER: u64 = 1;
pub const LEAVE: u64 = 0;
