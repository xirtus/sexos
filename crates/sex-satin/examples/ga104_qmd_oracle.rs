// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Reproduce the host GA104 QMD fixture used against Mesa NAK 25.0.3.
use sex_satin::qmd::{build, Launch};
use std::io::{self, Write};

fn main() -> io::Result<()> {
    let qmd = build(&Launch {
        program: 0x2_0000_1000,
        regs: 24,
        local_size: [64, 2, 1],
        groups: [100, 3, 1],
        shared_bytes: 5000,
        barriers: 1,
        root: 0x2_0000_2000,
        root_bytes: 0x280,
        release: None,
    }).expect("fixed QMD fixture is valid");
    io::stdout().write_all(&qmd.bytes())
}
