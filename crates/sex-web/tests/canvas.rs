// SPDX-License-Identifier: GPL-3.0-only
use sex_web::canvas::Canvases;
use sex_web::Fonts;

const FS: char = '\u{1f}';

fn ink(c: &Canvases) -> (usize, i32, i32, i32, i32) {
    let s = &c.surfaces[0].1;
    let (mut n, mut x0, mut y0, mut x1, mut y1) = (0, i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for (i, p) in s.pixels.iter().enumerate() {
        if p >> 24 > 64 {
            let (x, y) = ((i as u32 % s.width) as i32, (i as u32 / s.width) as i32);
            n += 1; x0 = x0.min(x); y0 = y0.min(y); x1 = x1.max(x); y1 = y1.max(y);
        }
    }
    (n, x0, y0, x1, y1)
}

#[test]
fn rotated_text_is_drawn_rotated() {
    let mut fonts = Fonts::new().unwrap();
    let mut flat = Canvases::new();
    flat.run(&mut fonts, 1, 200, 200, &format!("fo{FS}20px sans-serif\u{1e}ft{FS}HHHHHH{FS}50{FS}100"));
    let (n, x0, y0, x1, y1) = ink(&flat);
    assert!(n > 50 && x1 - x0 > 2 * (y1 - y0), "flat text is wide: {:?}", (x0, y0, x1, y1));

    // Rotated a quarter turn about (100, 100), the same text runs downwards.
    let mut turned = Canvases::new();
    turned.run(&mut fonts, 1, 200, 200, &format!("fo{FS}20px sans-serif\u{1e}tf{FS}0{FS}1{FS}-1{FS}0{FS}100{FS}100\u{1e}ft{FS}HHHHHH{FS}-50{FS}0"));
    let (m, x0, y0, x1, y1) = ink(&turned);
    assert!(m > n / 2 && y1 - y0 > 2 * (x1 - x0), "rotated text is tall: {:?}", (x0, y0, x1, y1));
    assert!(y0 >= 45 && x0 >= 98, "rotated text runs down from (100, 50), right of the pivot: {:?}", (x0, y0, x1, y1));

    // A nonuniform scale stretches the glyphs.
    let mut wide = Canvases::new();
    wide.run(&mut fonts, 1, 400, 200, &format!("fo{FS}20px sans-serif\u{1e}tf{FS}2{FS}0{FS}0{FS}0.5{FS}0{FS}0\u{1e}ft{FS}HHHHHH{FS}10{FS}200"));
    let (_, wx0, wy0, wx1, wy1) = ink(&wide);
    let (_, fx0, fy0, fx1, fy1) = ink(&flat);
    assert!((wx1 - wx0) > 3 * (fx1 - fx0) / 2 && (wy1 - wy0) < 3 * (fy1 - fy0) / 4);
}

#[test]
fn resizing_clears_the_canvas() {
    let mut fonts = Fonts::new().unwrap();
    let mut c = Canvases::new();
    c.run(&mut fonts, 1, 20, 10, &format!("fr{FS}0{FS}0{FS}20{FS}10"));
    assert_eq!(ink(&c).0, 200);
    c.run(&mut fonts, 1, 20, 10, &format!("lw{FS}5\u{1e}sz{FS}20{FS}10"));
    assert_eq!(ink(&c).0, 0);
}

#[test]
fn draw_image_copies_another_canvas() {
    let mut fonts = Fonts::new().unwrap();
    let mut c = Canvases::new();
    // Canvas 1: red left half, green right half.
    c.run(&mut fonts, 1, 20, 10, &format!("fs{FS}c{FS}#ff0000\u{1e}fr{FS}0{FS}0{FS}10{FS}10\u{1e}fs{FS}c{FS}#00ff00\u{1e}fr{FS}10{FS}0{FS}10{FS}10"));
    // Canvas 2 copies the green half to its left edge, at the same size, then the whole
    // of canvas 1 stretched over its lower half.
    c.run(&mut fonts, 2, 20, 20, &format!("di{FS}canvas:1{FS}10{FS}0{FS}10{FS}10{FS}0{FS}0{FS}10{FS}10\u{1e}di{FS}canvas:1{FS}0{FS}0{FS}20{FS}10{FS}0{FS}10{FS}20{FS}10"));
    let s = &c.surfaces[1].1;
    let at = |x: u32, y: u32| s.pixels[(y * s.width + x) as usize];
    assert_eq!(at(0, 0), 0xFF00_FF00, "copied green");
    assert_eq!(at(9, 9), 0xFF00_FF00);
    assert_eq!(at(10, 0) >> 24, 0, "nothing drawn beside the copy");
    assert_eq!(at(2, 15), 0xFFFF_0000, "red on the left of the stretched copy");
    assert_eq!(at(17, 15), 0xFF00_FF00);
    // A scaled source rectangle hanging off the picture paints only where the picture is:
    // source (-5, 0, 10, 10) into (0, 0, 20, 20) leaves the left half alone.
    c.run(&mut fonts, 4, 20, 20, &format!("di{FS}canvas:1{FS}-5{FS}0{FS}10{FS}10{FS}0{FS}0{FS}20{FS}20"));
    let s4 = &c.surfaces[2].1;
    assert!((0..20).all(|y| (0..9).all(|x| s4.pixels[(y * 20 + x) as usize] == 0)), "left half untouched");
    assert_eq!(s4.pixels[(10 * 20 + 15) as usize], 0xFFFF_0000, "red copied on the right");
    // A missing picture draws nothing.
    c.run(&mut fonts, 3, 4, 4, &format!("di{FS}canvas:9{FS}0{FS}0{FS}4{FS}4{FS}0{FS}0{FS}4{FS}4"));
    assert!(c.surfaces[3].1.pixels.iter().all(|&p| p == 0));
}

#[test]
fn draw_image_sees_the_source_as_it_was_at_each_call() {
    // One script: paint the source red, copy it, paint it blue, copy it again.
    let html = r#"<canvas id="a" width="4" height="4"></canvas><canvas id="b" width="8" height="4"></canvas><script>
      const src = document.getElementById('a'), s = src.getContext('2d'), d = document.getElementById('b').getContext('2d');
      s.fillStyle = '#ff0000'; s.fillRect(0, 0, 4, 4); d.drawImage(src, 0, 0);
      s.fillStyle = '#0000ff'; s.fillRect(0, 0, 4, 4); d.drawImage(src, 4, 0);
    </script>"#;
    let dom = sex_html::parse::parse(html);
    let code = dom.descendants(0).into_iter().find(|&n| dom.tag(n) == Some("script")).map(|n| dom.text_content(n)).unwrap();
    let mut script = sex_js::Script::new(sex_js::Document::new(dom, "", (100, 100), || 0), sex_js::Limits::default()).unwrap();
    script.eval(&code, "t").unwrap();
    let mut fonts = Fonts::new().unwrap();
    let mut c = Canvases::new();
    let queue = std::mem::take(&mut script.page_mut().canvas_queue);
    c.run_queue(&mut fonts, &script.page().dom, queue);
    let b = &c.surfaces.iter().find(|(_, s)| s.width == 8).unwrap().1;
    assert_eq!(b.pixels[0], 0xFFFF_0000, "the first copy is red");
    assert_eq!(b.pixels[5], 0xFF00_00FF, "the second copy is blue");
}

#[test]
fn procedural_image_data_reaches_canvas_and_webgl_in_order() {
    let dom = sex_html::parse::parse("<canvas id='src' width='3' height='2'></canvas><canvas id='dst'></canvas>");
    let mut doc = sex_js::Document::new(dom, "", (100, 100), || 0);
    let canvases = sex_web::canvas::PageCanvases::new();
    canvases.connect(&mut doc);
    let mut script = sex_js::Script::new(doc, sex_js::Limits::default()).unwrap();
    script.eval(r#"
        const source = document.getElementById('src'), ctx = source.getContext('2d');
        ctx.fillStyle = '#0000ff'; ctx.fillRect(0, 0, 3, 2);
        ctx.globalAlpha = 0; ctx.translate(12, 12);
        const image = ctx.createImageData(3, 2);
        image.data.set([255,0,0,255, 0,255,0,128, 5,6,7,0], 12);
        ctx.putImageData(image, -1, 0, 3, 2, -2, -1);
        image.data.fill(0);
        console.log(Array.from(ctx.getImageData(2, 2, -3, -1).data).join(','));
        const gl = document.getElementById('dst').getContext('webgl');
        const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, source);
        ctx.putImageData(image, 0, 0);
        const fb = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
        gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0);
        const out = new Uint8Array(12);
        gl.readPixels(0, 1, 3, 1, gl.RGBA, gl.UNSIGNED_BYTE, out);
        console.log(gl.getError(), Array.from(out).join(','));
    "#, "canvas-pixels.js").unwrap();
    let logs: Vec<_> = script.page().log.iter().map(|(_, s)| s.as_str()).collect();
    assert_eq!(logs, [
        "0,0,0,0,0,255,0,128,0,0,0,0",
        "0 0,255,0,128,0,0,0,0,0,0,255,255",
    ]);
    let mut fonts = Fonts::new().unwrap();
    let changed = canvases.present(&mut fonts, script.page_mut());
    assert_eq!(changed.len(), 1);
    let image = &fonts.images.iter().find(|(s, _)| *s == format!("canvas:{}", changed[0])).unwrap().1;
    assert!(image.pixels.iter().all(|&p| p == 0));
    script.eval("ctx.reset(); ctx.fillStyle='red'; ctx.fillRect(0,0,1,1);", "paint.js").unwrap();
    canvases.present(&mut fonts, script.page_mut());
    script.eval("console.log(Array.from(ctx.getImageData(0,0,1,1).data).join(','));", "read.js").unwrap();
    assert_eq!(script.page().log.last().unwrap().1, "255,0,0,255");
}

#[test]
fn unverified_image_taints_copies_until_resize() {
    let dom = sex_html::parse::parse("<canvas id='a' width='1' height='1'></canvas><canvas id='b'></canvas><img id='pic' src='https://other.test/img'>");
    let mut doc = sex_js::Document::new(dom, "https://page.test/", (10, 10), || 0);
    doc.pictures.push(("https://other.test/img".into(), std::rc::Rc::new(sex_image::Image {
        width: 1, height: 1, pixels: vec![0xffff0000],
    })));
    let canvases = sex_web::canvas::PageCanvases::new();
    canvases.connect(&mut doc);
    let mut script = sex_js::Script::new(doc, sex_js::Limits::default()).unwrap();
    script.eval(r#"
        const a=document.getElementById('a'), b=document.getElementById('b');
        const ca=a.getContext('2d'), cb=b.getContext('2d');
        ca.drawImage(document.getElementById('pic'), 0, 0, 1, 1);
        cb.drawImage(a, 0, 0);
        try { cb.getImageData(0,0,1,1); } catch(e) { console.log(e.name); }
        b.width = b.width;
        console.log(cb.getImageData(0,0,1,1).data[0]);
    "#, "origin.js").unwrap();
    assert_eq!(script.page().log.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(), ["SecurityError", "0"]);
}

#[test]
fn bitmap_decodes_blob_pixels_and_survives_source_close_after_drawing() {
    let dom = sex_html::parse::parse("<canvas id='dst' width='2' height='1'></canvas>");
    let mut doc = sex_js::Document::new(dom, "https://bitmap.test/", (2,1), || 0);
    let canvases = sex_web::canvas::PageCanvases::new();
    canvases.connect(&mut doc);
    let mut script = sex_js::Script::new(doc, sex_js::Limits::default()).unwrap();
    script.eval(r#"
        const bytes = Uint8Array.from(atob('iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAADklEQVR4nGP4z8DwHwQBEPgD/U6VwW8AAAAASUVORK5CYII='), c => c.charCodeAt(0));
        (async () => {
            const blob = new Blob([bytes], {type:'image/png'});
            const bitmap = await createImageBitmap(blob);
            const ctx = document.getElementById('dst').getContext('2d');
            console.log(bitmap instanceof ImageBitmap, bitmap.width, bitmap.height);
            ctx.drawImage(bitmap,0,0);
            bitmap.close();
            console.log(bitmap.width, ctx.getImageData(0,0,2,1).data.join(','));
            const crop = await createImageBitmap(blob, 1, 0, 1, 1, {resizeWidth:2});
            ctx.drawImage(crop,0,0);
            console.log(crop.width, crop.height, ctx.getImageData(0,0,1,1).data.join(','));
        })();
    "#, "bitmap.js").unwrap();
    let log: Vec<_> = script.page().log.iter().map(|(_,msg)| msg.as_str()).collect();
    assert_eq!(log, ["true 2 1", "0 255,0,0,255,0,255,0,255", "2 2 0,255,0,255"]);
}
