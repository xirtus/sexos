// SPDX-License-Identifier: GPL-3.0-only
//! Writes the system font pack (`SXFP`, crates/sex-font/src/shared_pool.rs): every face
//! of the fallback stack (`stack::ALL`, Chinese, Japanese and Korean as their UI cuts,
//! `Face::pack_file`), one read-only copy that the kernel maps into every program at
//! boot (`sex_pdx::fonts`). Geist is not packed: every program carries its own.
//!
//!   cargo run -p sex-font --example make_font_pack -- OUT [ASSETS_DIR]
use sex_font::shared_pool::{family_hash, pack_pool, required_pool_size, FontSpec, SharedFontPool};
use sex_font::stack::ALL;
use std::path::PathBuf;


fn main() {
    let mut args = std::env::args().skip(1);
    let out = PathBuf::from(args.next().expect("usage: make_font_pack OUT [ASSETS_DIR]"));
    let assets = args.next().map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts"));
    let mut files: Vec<(u64, u16, bool, Vec<u8>, String)> = Vec::new();
    for face in ALL {
        let file = format!("noto/{}", face.pack_file());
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
