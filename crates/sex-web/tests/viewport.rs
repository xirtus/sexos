use sex_web::{Fonts, BAR};

#[test]
fn tiny_window_toolbar_never_writes_beyond_the_actual_surface() {
    let mut fonts = Fonts::new().unwrap();
    for (w, h) in [(1, 1), (8, 5), (23, 29), (31, 30), (64, 32), (0, 0)] {
        let page = sex_web::sex_html::render("<p>small</p>", w, (h - BAR).max(0), &fonts);
        let count = (w * h) as usize;
        let mut guarded = vec![0x11223344; count + 16];
        sex_web::frame(
            &page,
            &mut fonts,
            &mut guarded[..count],
            w,
            h,
            0,
            None,
            "a real address",
            true,
        );
        assert_eq!(&guarded[count..], &[0x11223344; 16], "{w}x{h}");
        if count > 0 {
            assert_ne!(guarded[0], 0x11223344);
        }
    }
}

#[test]
fn image_scaling_filters_coverage_and_respects_inherited_pixel_art_style() {
    use std::rc::Rc;
    let mut fonts = sex_web::Fonts::new().unwrap();
    fonts.images.push(("edge".into(), Rc::new(sex_web::Image {
        width: 2, height: 1, pixels: vec![0xffff0000, 0x000000ff],
    })));
    for (style, edge) in [("auto", 0xff4040), ("pixelated", 0xff0000)] {
        let html = format!("<body style='margin:0;background:white;image-rendering:{style}'><img src='edge' style='width:4px;height:1px;display:block'></body>");
        let page = sex_web::sex_html::render(&html, 150, 100, &fonts);
        let mut pixels = vec![0; 150 * (100 + sex_web::BAR as usize)];
        sex_web::frame(&page, &mut fonts, &mut pixels, 150, 100 + sex_web::BAR, 0, None, "", false);
        let row = &pixels[sex_web::BAR as usize * 150..];
        assert_eq!(row[0] & 0xffffff, 0xff0000);
        assert_eq!(row[1] & 0xffffff, edge);
        assert_eq!(row[3] & 0xffffff, 0xffffff);
    }
}
