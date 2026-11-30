// SPDX-License-Identifier: GPL-3.0-only
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{render, PixmapSettings, RenderCache, RenderSettings};

pub fn render_page(pdf: &Pdf, index: usize, scale: f32) -> Option<(Vec<u32>, usize, usize)> {
    let pages = pdf.pages();
    let page = pages.get(index)?;
    let cache = RenderCache::new();
    let pixmap = render(page, &cache, &InterpreterSettings::default(), &RenderSettings::default(),
        &PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE });
    let (w, h) = (pixmap.width() as usize, pixmap.height() as usize);
    let (rgba, _) = pixmap.data_as_u8_slice().as_chunks::<4>();
    let pixels = rgba.iter().map(|p| u32::from_be_bytes(*p) >> 8).collect();
    Some((pixels, w, h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// All twenty pages are exactly 1920 x 1080 pixels at scale 1.
    #[test]
    #[cfg_attr(debug_assertions, ignore = "run the timing gate in release mode")]
    fn twenty_text_pages_at_1080p() {
        let kids = (4..44).step_by(2).map(|id| format!("{id} 0 R")).collect::<Vec<_>>().join(" ");
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            format!("<< /Type /Pages /Kids [{kids}] /Count 20 >>"),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        ];
        for page in 0..20 {
            objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 1920 1080] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>", 5 + page * 2));
            let mut stream = String::from("BT /F1 20 Tf 40 1020 Td 30 TL\n");
            for line in 0..32 {
                stream.push_str(&format!("(Page {page}, line {line}: The quick brown fox jumps over the lazy dog.) Tj T*\n"));
            }
            stream.push_str("ET\n");
            objects.push(format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()));
        }
        let pdf = Pdf::new(crate::sample::assemble(objects)).unwrap();
        assert_eq!(pdf.pages().len(), 20);
        let mut times = Vec::new();
        for page in 0..20 {
            let start = Instant::now();
            let (pixels, w, h) = render_page(&pdf, page, 1.0).unwrap();
            let ink = pixels.iter().filter(|p| **p != 0xffffff).count();
            times.push(start.elapsed());
            assert_eq!((w, h), (1920, 1080));
            assert!(ink > 1000);
        }
        times.sort();
        println!("20 distinct pages: median {:?}, p95 {:?}, max {:?}", times[9], times[18], times[19]);
        assert!(times[19] < std::time::Duration::from_millis(50),
            "slowest of 20 full-resolution pages took {:?}", times[19]);
    }
}
