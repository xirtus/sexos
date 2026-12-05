// SPDX-License-Identifier: GPL-3.0-only
//! The console desk's rule for remote callers (the system Tether app): lines that write
//! disks or boot entries stay the person's to type.
#[path = "../crates/sex-pdx/src/console_remote.rs"]
mod console_remote;
use console_remote::remote_refused;

#[test]
fn remote_lines_that_write_disks_or_boot_are_refused() {
    for line in ["tether input on", "graft go", "graft 20 go", "graft replace 9 go", "install go", "  install 40 go img", "format", "mkfs /dev/x"] {
        assert!(remote_refused(line.as_bytes()), "{line}");
    }
    for line in ["graft", "graft parts", "graft replace 9", "install parts", "update http://192.168.1.177:8151/", "restart", "hw wifi", "tether input off", "tether input", "goto", "pkg prune foo", ""] {
        assert!(!remote_refused(line.as_bytes()), "{line}");
    }
}
