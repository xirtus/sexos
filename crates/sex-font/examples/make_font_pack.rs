// SPDX-License-Identifier: GPL-3.0-only
//! Writes the system font pack (`SXFP`, crates/sex-font/src/shared_pool.rs): every face
//! of the fallback stack (`stack::ALL`) and the Geist faces, one read-only copy that
//! the kernel maps into every program at boot (`sex_pdx::fonts`).
//!
//!   cargo run -p sex-font --example make_font_pack -- OUT [ASSETS_DIR]
use sex_font::shared_pool::{family_hash, pack_pool, required_pool_size, FontSpec, SharedFontPool};
use sex_font::stack::ALL;
use std::path::PathBuf;

const GEIST: &[(&str, u16, bool, &str)] = &[
    ("Geist Sans", 400, false, "geist/Geist-Regular.ttf"),
    ("Geist Sans", 500, false, "geist/Geist-Medium.ttf"),
    ("Geist Sans", 600, false, "geist/Geist-SemiBold.ttf"),
    ("Geist Sans", 700, false, "geist/Geist-Bold.ttf"),
    ("Geist Sans", 400, true, "geist/Geist-Italic.ttf"),
    ("Geist Sans", 700, true, "geist/Geist-BoldItalic.ttf"),
    ("Geist Mono", 400, false, "geist/GeistMono-Regular.ttf"),
    ("Geist Mono", 500, false, "geist/GeistMono-Medium.ttf"),
    ("Geist Mono", 600, false, "geist/GeistMono-SemiBold.ttf"),
    ("Geist Mono", 700, false, "geist/GeistMono-Bold.ttf"),
];

fn main() {
    let mut args = std::env::args().skip(1);
    let out = PathBuf::from(args.next().expect("usage: make_font_pack OUT [ASSETS_DIR]"));
    let assets = args.next().map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts"));
    let mut files: Vec<(u64, u16, bool, Vec<u8>, String)> = Vec::new();
    for &(family, weight, italic, file) in GEIST {
        files.push((family_hash(family), weight, italic, std::fs::read(assets.join(file)).unwrap_or_else(|e| panic!("{file}: {e}")), file.into()));
    }
    for face in ALL {
        let file = format!("noto/{}", face.file());
        files.push((family_hash(face.family()), face.weight(), false, std::fs::read(assets.join(&file)).unwrap_or_else(|e| panic!("{file}: {e}")), file));
    }
    let specs: Vec<FontSpec> = files.iter().map(|(h, w, i, d, _)| FontSpec::with_hash(*h, *w, *i, d)).collect();
    let n = required_pool_size(&specs).expect("pool size");
    let mut buf = vec![0u8; n];
    pack_pool(&specs, &mut buf).expect("pack");
    SharedFontPool::from_bytes_verified(&buf).expect("the pack reads back");
    std::fs::write(&out, &buf).expect("write the pack");
    for (_, w, i, d, f) in &files { println!("{:>9}  {w}{}  {f}", d.len(), if *i { " italic" } else { "" }); }
    println!("{n} bytes, {} faces -> {}", files.len(), out.display());
}
