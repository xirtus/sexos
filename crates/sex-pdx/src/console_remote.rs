// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! What a remote caller may not run in the system console (host-tested by
//! `tests/console_remote.rs`).

/// Whether a desk line from a remote caller (the system Tether app, driven from another
/// computer) is one only the person at the keyboard may type: what writes disks or boot
/// entries. The same words the Spindle tether refuses (`tether_command::refused`):
/// `graft`/`install` with `go` among its words (`graft replace N go` too), `format`, `mkfs`.
pub fn remote_refused(line: &[u8]) -> bool {
    let mut words = line.split(|b| b.is_ascii_whitespace()).filter(|w| !w.is_empty());
    match words.next() {
        Some(b"install") | Some(b"graft") => words.any(|w| w == b"go"),
        Some(b"format") | Some(b"mkfs") => true,
        // Turning Tether's hands back on stays the person's to type.
        Some(b"tether") => words.next() == Some(b"input") && words.next() == Some(b"on"),
        _ => false,
    }
}
