// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_html::{css, layout, parse, styles, styles_at, url, FontKey, Host, Timeline};

struct StubHost;

impl Host for StubHost {
    fn text_width(&self, text: &str, font: FontKey) -> i32 {
        let char_w = (font.size / 2).clamp(4, 32);
        (text.chars().count().min(1024) as i32).saturating_mul(char_w)
    }

    fn metrics(&self, font: FontKey) -> (i32, i32) {
        let sz = font.size.clamp(6, 64);
        (sz, (sz / 4).max(1))
    }

    fn image_size(&self, _src: &str) -> Option<(i32, i32)> {
        Some((32, 32))
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 16384 {
        return;
    }

    if let Ok(text) = core::str::from_utf8(data) {
        // Optional NUL split lets the fuzzer supply separate HTML and external CSS sheets.
        let (html, extra_css) = match text.split_once('\0') {
            Some((h, c)) => (h, c),
            None => (text, ""),
        };

        let width = 320 + ((data[0] as i32) * 4);
        let height = 240 + ((data.get(1).copied().unwrap_or(90) as i32) * 4);

        // 1. HTML5 DOM parsing, cascade, and animation/transition timeline compute.
        let dom = parse::parse(html);
        let extra: &[&str] = if extra_css.is_empty() {
            &[]
        } else {
            &[extra_css]
        };
        let _ = styles(&dom, extra, width, height);

        let mut timeline = Timeline::starting_at(0);
        let _ = styles_at(&dom, extra, width, height, 0, &mut timeline);
        let _ = styles_at(&dom, extra, width, height, 250, &mut timeline);

        // 2. Standalone CSS stylesheet, @font-face, and media query parsing.
        let css_input = if extra_css.is_empty() { text } else { extra_css };
        let _ = css::parse_sheet(css_input, width);
        let _ = sex_html::font_faces(css_input, width);
        let _ = sex_html::page_font_faces(&dom, width);
        let _ = sex_html::stylesheet_links(&dom);
        let _ = sex_html::image_sources(&dom);

        // 3. Layout pass on bounded inputs.
        if html.len() <= 4096 {
            let _ = layout::render(html, width, height, &StubHost);
        }

        // 4. URL resolution and fragment parsing.
        let _ = url::resolve("https://example.com/dir/page.html", text);
        let _ = url::fragment(text);
    }
});
