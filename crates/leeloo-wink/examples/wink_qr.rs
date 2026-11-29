// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Writes a QR code as a PBM image (4 px per module, 4-module quiet zone) to stdout.
//! `wink_qr fido` draws a sample sign-in code; `wink_qr <L|M|Q|H> <text>` any text.
use leeloo_wink::hybrid::{QrOffer, Request};
use leeloo_wink::qr::{self, Ecc, QrCode};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = if args.first().map(String::as_str) == Some("fido") {
        let offer = QrOffer::new(&[7; 32], [9; 16], 1_795_900_000, Request::GetAssertion).unwrap();
        eprintln!("{}", offer.url());
        qr::fido_code(&offer.url()).unwrap()
    } else {
        let ecc = match args[0].as_str() { "L" => Ecc::Low, "M" => Ecc::Medium, "Q" => Ecc::Quartile, _ => Ecc::High };
        QrCode::encode_text(&args[1], ecc).unwrap()
    };
    eprintln!("version {} ecc {:?} mask {}", code.version, code.ecc, code.mask);
    let (scale, quiet) = (4, 4);
    let px = (code.size + 2 * quiet) * scale;
    println!("P1\n{px} {px}");
    for y in 0..px {
        let row: Vec<&str> = (0..px).map(|x| {
            let (mx, my) = ((x / scale) as isize - quiet as isize, (y / scale) as isize - quiet as isize);
            if mx >= 0 && my >= 0 && code.get(mx as usize, my as usize) { "1" } else { "0" }
        }).collect();
        println!("{}", row.join(" "));
    }
}
