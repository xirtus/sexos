use sex_web::sex_html::layout::{layout_in, FontKey, Host, Item, Page};
use sex_web::sex_html::{parse, styles};
use sex_web::{measure, paint, paint_stats, Fonts, Image, Target};

fn blank_page(w: i32, h: i32) -> Page {
    Page {
        width: w,
        height: h,
        background: 0xFFFF_FFFF,
        title: String::new(),
        items: Vec::new(),
        links: Vec::new(),
        anchors: Vec::new(),
        boxes: Vec::new(),
        layers: Vec::new(),
        clips: Vec::new(),
        item_clips: Vec::new(),
        stickies: Vec::new(),
        item_sticky: Vec::new(),
        transforms: Vec::new(),
        item_transform: Vec::new(),
    }
}

#[test]
fn viewport_culling_skips_offscreen_vertical_and_horizontal_items() {
    let mut fonts = Fonts::new().expect("fonts");
    let mut page = blank_page(1200, 5000);
    // 100 vertically stacked rectangles, 50px each (0..5000px)
    for i in 0..100 {
        page.items.push(Item::Rect {
            x: 10,
            y: i * 50,
            w: 100,
            h: 40,
            color: 0xFF22_4466,
            radius: 4,
        });
    }
    // 20 items horizontally off-screen to the right (x = 900..1000) in the visible y band
    for i in 0..20 {
        page.items.push(Item::Rect {
            x: 900,
            y: 1000 + i * 10,
            w: 80,
            h: 8,
            color: 0xFF88_2222,
            radius: 0,
        });
    }

    let (w, h) = (400, 300);
    let mut pixels = vec![0u32; (w * h) as usize];
    let mut target = Target {
        pixels: &mut pixels,
        width: w,
        height: h,
        scroll: 1000,
        top: 0,
        premul: false,
        clip: None,
        stride: w,
    };

    let stats = paint_stats(&page, &mut fonts, &mut target, None);
    assert_eq!(stats.total, 120);
    // Viewport covers y in [1000, 1300): only 6 vertical rects (i = 20..26) are visible.
    assert_eq!(stats.drawn, 6, "unexpected drawn count: {stats:?}");
    assert_eq!(stats.culled_vertical, 94, "unexpected vertical culled: {stats:?}");
    assert_eq!(stats.culled_horizontal, 20, "unexpected horizontal culled: {stats:?}");
}

#[test]
fn dirty_rect_paint_matches_full_paint_inside_dirty_region_and_preserves_outside() {
    let mut fonts = Fonts::new().expect("fonts");
    let html = r#"
        <html><body style="margin:0;background:#ffffff">
            <div style="width:300px;height:60px;background:#112233;border-radius:10px;color:#ffffff;padding:8px">
                Header <u>underlined</u> <b>bold</b> text
            </div>
            <div style="width:300px;height:60px;background:#445566;border-radius:8px;margin-top:10px;color:#ffeeaa">
                Middle row content
            </div>
            <div style="width:300px;height:60px;background:#778899;margin-top:10px">
                Bottom row
            </div>
        </body></html>
    "#;
    let dom = parse::parse(html);
    let st = styles(&dom, &[], 320, 240);
    let page = layout_in(&dom, &st, 320, 240, &fonts);

    let (w, h) = (320, 240);
    let mut full = vec![0x00AA_BBCCu32; (w * h) as usize];
    let mut t_full = Target {
        pixels: &mut full,
        width: w,
        height: h,
        scroll: 0,
        top: 0,
        premul: false,
        clip: None,
        stride: w,
    };
    paint(&page, &mut fonts, &mut t_full, None);

    // Dirty rect covers only the middle row: [20, 70, 200, 70].
    let dirty = [20, 70, 200, 70];
    let sentinel = 0x00DE_ADBEu32;
    let mut partial = vec![sentinel; (w * h) as usize];
    let mut t_part = Target {
        pixels: &mut partial,
        width: w,
        height: h,
        scroll: 0,
        top: 0,
        premul: false,
        clip: Some(dirty),
        stride: w,
    };
    let stats = paint_stats(&page, &mut fonts, &mut t_part, None);
    assert!(stats.culled_vertical > 0, "expected dirty rect to cull items outside y band: {stats:?}");

    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) as usize;
            let inside = x >= dirty[0] && x < dirty[0] + dirty[2] && y >= dirty[1] && y < dirty[1] + dirty[3];
            if inside {
                assert_eq!(partial[idx], full[idx], "pixel mismatch inside dirty rect at ({x}, {y})");
            } else {
                assert_eq!(partial[idx], sentinel, "pixel modified outside dirty rect at ({x}, {y})");
            }
        }
    }
}

#[test]
fn scaled_image_dda_matches_exact_integer_division() {
    let mut fonts = Fonts::new().expect("fonts");
    let (iw, ih) = (7usize, 5usize);
    let mut src_pixels = Vec::with_capacity(iw * ih);
    for y in 0..ih {
        for x in 0..iw {
            src_pixels.push(0xFF00_0000 | ((y as u32 * 40) << 16) | ((x as u32 * 30) << 8) | 0x55);
        }
    }
    fonts.images.push((
        String::from("test://img"),
        std::rc::Rc::new(Image { width: iw, height: ih, pixels: src_pixels.clone() }),
    ));

    let mut page = blank_page(100, 100);
    let (dx, dy, dw, dh) = (5, 7, 29, 19);
    page.items.push(Item::Image {
        x: dx,
        y: dy,
        w: dw,
        h: dh,
        src: String::from("test://img"),
        alt: String::new(),
        pixelated: true,
    });

    let (w, h) = (64, 64);
    let mut pixels = vec![0u32; (w * h) as usize];
    let mut target = Target {
        pixels: &mut pixels,
        width: w,
        height: h,
        scroll: 0,
        top: 0,
        premul: false,
        clip: Some([10, 10, 20, 14]),
        stride: w,
    };
    paint(&page, &mut fonts, &mut target, None);

    for ty in 10..24 {
        for tx in 10..30 {
            let sx = ((tx - dx) as i64 * iw as i64 / dw as i64) as usize;
            let sy = ((ty - dy) as i64 * ih as i64 / dh as i64) as usize;
            let expected = src_pixels[sy * iw + sx] & 0x00FF_FFFF;
            assert_eq!(pixels[(ty * w + tx) as usize], expected, "scaled pixel mismatch at ({tx}, {ty})");
        }
    }
}

#[test]
fn fonts_text_width_cache_matches_uncached_measure() {
    let fonts = Fonts::new().expect("fonts");
    let keys = [
        FontKey { size: 14, bold: false, italic: false, mono: false, face: 0 },
        FontKey { size: 16, bold: true, italic: false, mono: false, face: 0 },
        FontKey { size: 18, bold: false, italic: true, mono: true, face: 0 },
    ];
    let samples = [" ", "hello", "Kaleidoscope", "AVATAR", "0123456789"];
    for &font in &keys {
        for &s in &samples {
            let expected = measure(s, font);
            // First call populates cache, second call hits cache.
            assert_eq!(fonts.text_width(s, font), expected);
            assert_eq!(fonts.text_width(s, font), expected);
        }
    }
}
