// SPDX-License-Identifier: GPL-3.0-only
//! Renders the shared font picker into PPM files on the host, at two window
//! sizes, so its layout can be eyeballed without booting QEMU.
//!
//!     cargo run -p shuttle --example picker
//!
//! Writes `shuttle-picker-480x360.ppm` (the classic size) and
//! `shuttle-picker-640x480.ppm` (a larger window) into the current directory.
fn main() {
    for (w, h) in [(480usize, 360usize), (640usize, 480usize)] {
        let mut picker = shuttle::FontPicker::new();
        // Select a bold face so the catalog's new entries show in the specimen.
        picker.handle_key(shuttle::PickerKey::Down);
        let mut buf = vec![0u32; w * h];
        picker.render(&mut buf, w, h);
        let path = format!("shuttle-picker-{w}x{h}.ppm");
        let mut ppm = String::with_capacity(64 + w * h * 9);
        ppm.push_str(&format!("P3\n{w} {h}\n255\n"));
        for px in &buf {
            ppm.push_str(&format!(
                "{} {} {}\n",
                (px >> 16) & 0xFF,
                (px >> 8) & 0xFF,
                px & 0xFF
            ));
        }
        std::fs::write(&path, ppm).expect("write ppm");
        println!("wrote {path}");
    }
}
