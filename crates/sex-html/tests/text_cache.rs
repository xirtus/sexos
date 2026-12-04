use core::cell::Cell;
use sex_html::layout::{layout_in, CachingHost, FontKey, Host};
use sex_html::{parse, styles};

struct CountingHost {
    width_calls: Cell<usize>,
    metric_calls: Cell<usize>,
}

impl CountingHost {
    fn new() -> Self {
        Self { width_calls: Cell::new(0), metric_calls: Cell::new(0) }
    }
}

impl Host for CountingHost {
    fn text_width(&self, text: &str, font: FontKey) -> i32 {
        self.width_calls.set(self.width_calls.get() + 1);
        text.chars().count() as i32 * (font.size / 2).max(1)
    }
    fn metrics(&self, font: FontKey) -> (i32, i32) {
        self.metric_calls.set(self.metric_calls.get() + 1);
        (font.size * 4 / 5, font.size / 5)
    }
}

#[test]
fn layout_caches_repeated_text_width_and_metrics_calls() {
    let mut html = String::from("<html><body><div style='display:flex;gap:8px'>");
    for _ in 0..40 {
        html.push_str("<p>the quick brown fox jumps over the lazy dog and the fox runs</p>");
    }
    html.push_str("</div></body></html>");

    let dom = parse::parse(&html);
    let st = styles(&dom, &[], 800, 600);
    let host = CountingHost::new();
    let page = layout_in(&dom, &st, 800, 600, &host);

    // 40 paragraphs x 13 words + 12 spaces = 1000+ raw token measurements (x2 with flex intrinsic pass).
    // With CachingHost, only unique words + " " (~11 tokens) should hit the underlying host.
    assert!(page.items.len() > 40);
    assert!(
        host.width_calls.get() < 40,
        "expected < 40 uncached text_width calls, got {}",
        host.width_calls.get()
    );
    assert!(
        host.metric_calls.get() <= 4,
        "expected <= 4 uncached metrics calls, got {}",
        host.metric_calls.get()
    );
}

#[test]
fn caching_host_matches_inner_across_fonts_and_lengths() {
    let inner = CountingHost::new();
    let cached = CachingHost::new(&inner);
    let f1 = FontKey { size: 16, bold: false, italic: false, mono: false, face: 0 };
    let f2 = FontKey { size: 16, bold: true, italic: false, mono: false, face: 0 };
    let f3 = FontKey { size: 24, bold: false, italic: false, mono: true, face: 0 };

    assert_eq!(cached.text_width("hello", f1), 40);
    assert_eq!(cached.text_width("hello", f1), 40);
    assert_eq!(cached.text_width("hello", f2), 40);
    assert_eq!(cached.text_width("hello", f3), 60);
    assert_eq!(cached.text_width("hello", f3), 60);
    assert_eq!(inner.width_calls.get(), 3);

    // Long string (> 64 bytes) bypasses cache safely without panicking or returning wrong width.
    let long = "a".repeat(100);
    assert_eq!(cached.text_width(&long, f1), 800);
    assert_eq!(cached.text_width(&long, f1), 800);
    assert_eq!(inner.width_calls.get(), 5);
}
