// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_gpu_nv::{boot_console::{BootConsole, BootFramebuffer}, rpc};

const BAR1: u64 = 0x6000000000;
const INST: u64 = 0x6200000000;

fn frame(physical_base: u64, pitch_bytes: u64, height: u64) -> BootFramebuffer {
    BootFramebuffer { physical_base, pitch_bytes, height }
}

#[test]
fn console_size_uses_exact_aperture_and_pitch_times_height() {
    let intel = frame(0x4000000000, 7680, 1080);
    for address in [BAR1, INST + (16 << 20)] {
        let frames = [intel, frame(address, 1024, 64), frame(address, 1024, 65)];
        let console = BootConsole::from_inventory(BAR1, INST, Some(&frames)).unwrap();
        assert_eq!(console.bytes(), 131072);
        let mut wire = [0xff; rpc::SYSTEM_INFO_SIZE];
        rpc::system_info(&mut wire, &rpc::SystemInfo { boot_console: Some(console), ..Default::default() });
        assert_eq!(&wire[48..56], &131072u64.to_le_bytes());
    }
    for frames in [&[][..], &[intel, frame(BAR1 + 1, 4, 1)][..]] {
        assert_eq!(BootConsole::from_inventory(BAR1, INST, Some(frames)).unwrap().bytes(), 0);
    }
}

#[test]
fn invalid_or_missing_inventory_cannot_attest_a_console_size() {
    assert!(BootConsole::from_inventory(BAR1, INST, None).is_err());
    assert!(BootConsole::from_inventory(0, INST, Some(&[])).is_err());
    assert!(BootConsole::from_inventory(BAR1, u64::MAX, Some(&[])).is_err());
    for frames in [
        vec![frame(BAR1, u64::MAX, 2)],
        vec![frame(1, 0, 1080)],
        vec![frame(u64::MAX, 4, 1)],
        vec![frame(BAR1, 4, 1), frame(INST + (16 << 20), 4, 1)],
    ] {
        assert!(BootConsole::from_inventory(BAR1, INST, Some(&frames)).is_err());
    }
    assert!(BootConsole::from_inventory(1, INST, Some(&[frame(1, u64::MAX, 1)])).is_err());
}
