// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Writes a sample Wink sign-in code in the Leeloo look: `wink_art` as SVG, `wink_art --ppm`
//! as the native drawing (what SexOS paints, 10 px per module).
use leeloo_wink::hybrid::{QrOffer, Request};
use leeloo_wink::{qr, qr_art};

fn main() {
    let offer = QrOffer::new(&[7; 32], [9; 16], 1_795_900_000, Request::GetAssertion).unwrap();
    let code = qr::fido_code(&offer.url()).unwrap();
    if std::env::args().nth(1).as_deref() != Some("--ppm") {
        print!("{}", qr_art::svg(&code, ""));
        return;
    }
    let px = (code.size + 2 * qr_art::QUIET) * 10;
    println!("P3\n{px} {px}\n255");
    let mix = |a: u32, b: u32, k: u8, shift: u32| (((a >> shift & 255) * (255 - k as u32) + (b >> shift & 255) * k as u32) / 255).to_string();
    let mut row = Vec::new();
    qr_art::paint(&code, px, false, |x, _, p| {
        for shift in [16, 8, 0] { row.push(mix(qr_art::PAPER, qr_art::INK, p.ink, shift)); }
        if x + 1 == px { println!("{}", row.join(" ")); row.clear(); }
    });
}
