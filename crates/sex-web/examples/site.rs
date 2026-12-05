//! Runs a saved web page the way the Web program loads it, for finding what breaks on
//! real sites: `cargo run -p sex-web --example site -- ROOT URL [out.ppm width height]`.
//! Every address is read from ROOT/HOST/PATH (the query left out; `index.html` for a
//! path ending in `/`); a missing file is a failed load. Scripts run in the program's
//! order (classic, then deferred and module scripts, with their imports), timers run
//! until the page is quiet, and the console, the modules loaded and the layout are printed.
#[path = "site/viewer.rs"]
mod viewer;
use sex_web::{sex_html, Fonts};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[path = "site/source.rs"]
mod source;
use source::{load,load_script,live,resource,LIVE};
#[path = "site/browser.rs"]
mod browser;
use browser::{configure_cores,run_browser};
#[path = "site/youtube_search.rs"]
mod youtube_search;
#[path = "site/youtube_channel.rs"]
mod youtube_channel;

static REPLAY_NS: AtomicU64 = AtomicU64::new(0);

// A clock read advances one microsecond so scripts that wait for time can finish.
fn replay_clock() -> u64 { REPLAY_NS.fetch_add(1_000, Ordering::Relaxed) + 1_000 }

fn clock() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|s| s == "--mac-render") {
        run_browser(&args);
        return;
    }
    LIVE.store(std::env::var_os("SITE_LIVE").is_some(), Ordering::Relaxed);
    let root = PathBuf::from(&args[0]);
    let url = args[1].clone();
    let num = |i:usize,d:i32| args.get(i).and_then(|v|v.parse().ok()).unwrap_or(d);
    let html = String::from_utf8_lossy(&load(&root,&url).expect("page")).into_owned();
    configure_cores(false);
    render_page(&root,url,html,(num(3,410),num(4,330)),args.get(2),None);
}

enum StartupScript {
    Inline(String),
    External(usize),
}

fn load_startup_resources(root: &Path, urls: &[String], parallel: bool) -> Vec<Option<Vec<u8>>> {
    use std::sync::{atomic::{AtomicUsize, Ordering}, Mutex};
    const WORKERS: usize = 4;
    if !parallel || urls.len() < 2 {
        return urls.iter().map(|url| load_script(root, url)).collect();
    }
    let next = AtomicUsize::new(0);
    let replies = Mutex::new(vec![None; urls.len()]);
    std::thread::scope(|scope| {
        for _ in 0..WORKERS.min(urls.len()) {
            scope.spawn(|| {
                while !source::interrupted() {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(url) = urls.get(index) else { break };
                    let bytes = load_script(root, url);
                    replies.lock().unwrap()[index] = bytes;
                }
            });
        }
    });
    replies.into_inner().unwrap()
}

fn render_page(
    root: &Path, url: String, html: String, (w, h): (i32, i32),
    out: Option<&String>, mut viewer: Option<&mut viewer::Viewer>,
) {
    let page_origin = sex_fetch::Url::parse(&url).ok().map(|u| u.origin());
    let dom = sex_html::parse::parse(&html);
    let mut fonts = Fonts::new().unwrap();
    let mut resources: Vec<String> = sex_html::stylesheet_links(&dom)
        .iter()
        .filter_map(|href| sex_html::url::resolve(&url, href))
        .collect();
    let stylesheet_count = resources.len();
    let canvases = sex_web::canvas::PageCanvases::new();
    let same_origin = |target: &str| page_origin.as_ref().is_some_and(|origin|
        sex_fetch::Url::parse(target).is_ok_and(|parsed| parsed.origin() == *origin));
    let picture_bytes = |base: &str, src: &str| {
        if src.trim().get(..5).is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:")) {
            return sex_web::data_image_bytes(src);
        }
        let requested = sex_html::url::resolve(base, src)?;
        let (final_url, bytes) = resource(root, &requested)?;
        if same_origin(&requested) && same_origin(&final_url) { canvases.allow_image(src); }
        Some(bytes)
    };
    let load_markup_images = |base: &str, dom: &sex_html::dom::Dom, fonts: &mut Fonts| {
        for src in sex_html::image_sources(dom) {
            if let Some(bytes) = picture_bytes(base, src) {
                fonts.add_picture(src, &bytes, (w - 16).max(1) as usize, 2000);
            }
        }
    };
    // A live image can take seconds. Give the window its styled document
    // as soon as parser scripts have run, then fetch the markup images.
    let defer_images = viewer.is_some() && LIVE.load(Ordering::Relaxed)
        && !sex_html::image_sources(&dom).is_empty();
    if !defer_images {
        load_markup_images(&url, &dom, &mut fonts);
    }
    let mut script_plan = Vec::new();
    let mut map: Vec<(String, String)> = Vec::new();
    for n in dom.descendants(0) {
        if dom.tag(n) != Some("script") { continue; }
        let ty = dom.attr(n, "type").unwrap_or("").trim().to_ascii_lowercase();
        let module = ty == "module";
        if ty == "importmap" { map.extend(sex_js::document::import_map(&url, &dom.text_content(n))); continue; }
        if !(ty.is_empty() || ty.contains("javascript") || module || ty.contains("ecmascript")) { continue; }
        if !module && dom.attr(n, "nomodule").is_some() { continue; }
        let deferred = module || (dom.attr(n, "defer").is_some() && dom.attr(n, "src").is_some());
        let source = match dom.attr(n, "src") {
            Some(src) => {
                let Some(abs) = sex_html::url::resolve(&url, src) else { continue };
                let index = resources.len();
                resources.push(abs);
                StartupScript::External(index)
            }
            None => StartupScript::Inline(dom.text_content(n)),
        };
        script_plan.push((source, module, deferred));
    }
    // Download independently, then consume replies in CSS and parser-script order.
    let mut replies = load_startup_resources(root, &resources, viewer.is_some() && LIVE.load(Ordering::Relaxed));
    let sheets: Vec<_> = replies[..stylesheet_count].iter_mut()
        .filter_map(Option::take)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .collect();
    let (mut now, mut later) = (Vec::new(), Vec::new());
    for (source, module, deferred) in script_plan {
        let (body, name) = match source {
            StartupScript::External(index) => {
                let name = &resources[index];
                let Some(bytes) = replies[index].take() else {
                    eprintln!("script missing: {name}");
                    continue;
                };
                (String::from_utf8_lossy(&bytes).into_owned(), name.clone())
            }
            StartupScript::Inline(body) => (
                body,
                format!("{}#script{}", url, now.len() + later.len() + 1),
            ),
        };
        let item = (body, name, module);
        if deferred { later.push(item) } else { now.push(item) }
    }
    now.extend(later);
    // SITE_VIRTUAL_TIME advances page time by the timer delay even if a draw takes seconds.
    let virtual_time = std::env::var_os("SITE_VIRTUAL_TIME").is_some();
    let page_clock = if virtual_time { replay_clock } else { clock };
    let mut doc = sex_js::Document::new(dom, &url, (w, h), page_clock);
    #[cfg(feature = "gl-profile")]
    { doc.gl.profile_clock = Some(clock); }
    if let Some(window) = &viewer { doc.storage = Some(window.storage.clone()); }
    doc.measure = sex_web::canvas::measure_css;
    doc.pictures = fonts.images.clone();
    canvases.connect(&mut doc);
    doc.import_map = map;
    let mut script = sex_js::Script::new(doc, sex_js::Limits::default()).unwrap();
    if let Some(window) = &viewer { window.configure_script(&mut script); }
    let started = std::time::Instant::now();
    // SITE_PRE=file.js runs before the page's own scripts (to hook or trace them).
    if let Ok(pre) = std::env::var("SITE_PRE") { let _ = script.eval(&std::fs::read_to_string(pre).unwrap(), "pre.js"); }
    for (src, name, module) in &now {
        if source::interrupted() { break; }
        let t = std::time::Instant::now();
        let r = if *module {
            for _ in 0..64 {
                if source::interrupted() { break; }
                let need = match script.module_needs(src, name) {
                    Ok(need) => need,
                    Err(error) => { eprintln!("module dependency scan {name}: {error:?}"); break; }
                };
                if need.is_empty() { break; }
                for u in need {
                    let body = load_script(root, &u);
                    eprintln!("module {} {u}", if body.is_some() { "ok" } else { "MISSING" });
                    let failed = sex_js::document::failed_module(&u);
                    script.page_mut().modules.insert(u, body.map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or(failed));
                }
            }
            if source::interrupted() { break; }
            script.eval_module(src, name)
        } else { script.eval(src, name) };
        eprintln!("ran {} {:?} in {} ms: {}", if *module { "module" } else { "script" }, r.err(), t.elapsed().as_millis(), name.chars().take(120).collect::<String>());
    }
    script.dispatch("ready").unwrap();
    if viewer.is_some() && LIVE.load(Ordering::Relaxed) {
        youtube_channel::install(&mut script, &url);
    }
    if defer_images {
        if let Some(window) = &mut viewer {
            if !window.draw(&mut script, &mut fonts, &sheets, page_clock() / 1_000_000, true) {
                return;
            }
        }
        load_markup_images(&script.page().url, &script.page().dom, &mut fonts);
        script.page_mut().pictures = fonts.images.clone();
        script.page_mut().dirty = true;
    }
    // Timers, frames and fetches (answered from ROOT) for up to two seconds of page time.
    let ticks: usize = std::env::var("SITE_TICKS").ok().and_then(|v| v.parse().ok()).unwrap_or(if viewer.is_some() { usize::MAX } else { 200 });
    // SITE_EVAL=file.js runs a probe in the page once it settles; with SITE_AFTER=N
    // the page then runs N more ticks (a probe that clicks, then what follows).
    let after: usize = std::env::var("SITE_AFTER").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut told: Vec<String> = Vec::new();
    for round in 0..2 {
    if round == 1 {
        if let Ok(probe) = std::env::var("SITE_EVAL") { let r = script.eval(&std::fs::read_to_string(probe).unwrap(), "probe.js"); eprintln!("probe {:?}", r.err()); }
        if after == 0 { break; }
        script.dispatch("tick").unwrap();
    }
    for t in 0..(if round == 0 { ticks } else { after }) {
        if let Some(window) = &mut viewer {
            if !window.input(&mut script) { return; }
            if let Some(next)=script.page_mut().navigate.take().and_then(|href| sex_html::url::resolve(&script.page().url, &href)) {
                window.message(b'N',next.as_bytes());
                window.action=Some(viewer::Navigation::To(next));
                return;
            }
        }
        // Lay out now and then, as the browser does, so scripts see real boxes.
        if viewer.is_none() && t % 40 == 39 {
            let sheet_refs: Vec<&str> = sheets.iter().map(|s| s.as_str()).collect();
            let st = sex_html::styles_at(&script.page().dom, &sheet_refs, w, h, 0, &mut sex_html::Timeline::starting_at(0)).0;
            let laid = sex_html::layout::layout_in(&script.page().dom, &st, w, h, &mut fonts);
            script.page_mut().set_boxes(&laid.boxes);
        }
        let asked = std::mem::take(&mut script.page_mut().fetches);
        for ask in &asked {
            let abs = sex_html::url::resolve(&script.page().url, &ask.url).unwrap_or(ask.url.clone());
            let allow = viewer.is_none() || same_origin(&abs);
            let saved = if allow { load(root, &abs) } else { None };
            let (status, body) = match saved {
                Some(b) if ask.method.is_empty() || ask.method == "GET" => (200, b),
                _ if LIVE.load(Ordering::Relaxed) => {
                    let (status, final_url, body) = if viewer.is_some() {
                        page_origin.as_deref().map(|origin| source::viewer_fetch(origin, &abs, ask)).unwrap_or_default()
                    } else { live(&abs, ask) };
                    if status != 0 { script.page_mut().keep_head(ask.id, &final_url, ""); }
                    (status, body)
                }
                Some(b) => (200, b),
                None if allow => (404, Vec::new()),
                None => (0, Vec::new()),
            };
            eprintln!("fetch {status}");
            let n = body.len();
            script.page_mut().keep_body(ask.id, status, body);
            script.dispatch(&format!("fetched\t{}\t{status}\t{n}", ask.id)).unwrap();
        }
        // <script src> the page added (YouTube's player), as Kaleidoscope serves them.
        let classic = std::mem::take(&mut script.page_mut().classic_scripts);
        for ask in classic {
            let abs = sex_html::url::resolve(&script.page().url, &ask.url).unwrap_or(ask.url.clone());
            let body = load_script(root, &abs);
            eprintln!("classic script {} {abs}", if body.is_some() { "ok" } else { "MISSING" });
            if let Some(b) = &body {
                let _ = script.dispatch(&format!("script\t{}", ask.node));
                let t = std::time::Instant::now();
                let r = script.eval_resource(&String::from_utf8_lossy(b), &abs, false);
                eprintln!("ran classic {:?} in {} ms", r.err(), t.elapsed().as_millis());
                let _ = script.dispatch("script\t");
            }
            let _ = script.dispatch(&format!("scriptend\t{}\t{}", ask.node, body.is_some() as u8));
        }
        // Modules that import() calls wait for.
        let wanted = script.modules_wanted();
        if !wanted.is_empty() {
            for u in wanted {
                let body = load_script(root, &u);
                eprintln!("import() module {} {u}", if body.is_some() { "ok" } else { "MISSING" });
                let failed = sex_js::document::failed_module(&u);
                    script.page_mut().modules.insert(u, body.map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or(failed));
            }
            script.modules_ready().unwrap();
        }
        // Resolve dynamically created images through the same decoder as the guest.
        {
            let doc = script.page_mut();
            let mut srcs = std::mem::take(&mut doc.picture_asks);
            srcs.extend(sex_html::image_sources(&doc.dom).into_iter().map(String::from));
            srcs.retain(|src| !src.is_empty() && !told.contains(src));
            srcs.sort();
            srcs.dedup();
            if !srcs.is_empty() {
                let mut replies = Vec::with_capacity(srcs.len());
                for src in srcs {
                    if !fonts.images.iter().any(|(name, _)| name == &src) {
                        if let Some(body) = picture_bytes(&doc.url, &src) {
                            let retained = fonts.images.iter().map(|(_, image)| image.pixels.len()).sum();
                            let (mw, mh) = sex_web::script_picture_fit(&body, retained).unwrap_or((640, 640));
                            fonts.add_picture(&src, &body, mw, mh);
                        }
                    }
                    let reply = match fonts.images.iter().find(|(name, _)| name == &src) {
                        Some((_, img)) => format!("{src}\t1\t{}\t{}", img.width, img.height),
                        None => format!("{src}\t0\t0\t0"),
                    };
                    eprintln!("picture {}{}", src.chars().take(160).collect::<String>(), &reply[src.len()..]);
                    replies.push(reply);
                    told.push(src);
                }
                doc.dirty = true;
                doc.pictures = fonts.images.clone();
                script.dispatch(&format!("pictures\n{}", replies.join("\n"))).unwrap();
            }
        }
        let next = script.dispatch("tick").unwrap();
        let pixels_changed = !canvases.present(&mut fonts, script.page_mut()).is_empty();
        let gl_changed = sex_web::canvas::present_gl(&mut fonts, &mut script.page_mut().gl);
        if let Some(window) = &mut viewer {
            let now = page_clock() / 1_000_000;
            let (animated, _) = fonts.step_pictures(now);
            if !window.draw(&mut script, &mut fonts, &sheets, now, pixels_changed || gl_changed || animated) { return; }
            for (level, message) in script.page_mut().log.drain(..) { eprintln!("console {level}: {message}"); }
            if next < 0 { std::thread::sleep(std::time::Duration::from_millis(16)); }
        }
        if viewer.is_none() && next < 0 && script.page().fetches.is_empty() && script.page().modules_wanted.is_empty() { break; }
        if virtual_time {
            REPLAY_NS.fetch_add(next.max(0) as u64 * 1_000_000, Ordering::Relaxed);
        } else {
            std::thread::sleep(std::time::Duration::from_millis(next.clamp(0, 10) as u64));
        }
    }
    }
    #[cfg(feature = "gl-profile")]
    for (node, canvas) in &script.page().gl.by_node {
        let hash = sex_web::selftest::fnv1a_pixels(&canvas.ctx.color);
        eprintln!("GL canvas {node} {}x{} batches={} rgba_hash={hash:016x}", canvas.ctx.width, canvas.ctx.height, canvas.profile.batches);
        for (name, (calls, ns)) in &canvas.profile.stages {
            eprintln!("  {name}: calls={calls} elapsed_ms={:.3}", *ns as f64 / 1e6);
        }
    }
    eprintln!("scripts took {} ms, navigate={:?}", started.elapsed().as_millis(), script.page().navigate);
    for (l, t) in script.page_mut().log.drain(..) { eprintln!("console {l}: {}", t.lines().take(usize::MAX.min(std::env::var("SITE_LINES").ok().and_then(|v| v.parse().ok()).unwrap_or(4))).collect::<Vec<_>>().join(" | ")); }
    let sheet_refs: Vec<&str> = sheets.iter().map(|s| s.as_str()).collect();
    let mut tl = sex_html::Timeline::starting_at(0);
    { let sheet_refs: Vec<&str> = sheets.iter().map(|s| s.as_str()).collect(); let _ = sex_html::styles_at(&script.page().dom, &sheet_refs, w, h, 0, &mut tl); }
    let lt = std::time::Instant::now();
    let styles = sex_html::styles_at(&script.page().dom, &sheet_refs, w, h, 0, &mut tl).0;
    let styled = lt.elapsed().as_millis();
    // SITE_RESTYLE=N: style N more times (for profiling).
    for _ in 0..std::env::var("SITE_RESTYLE").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0) {
        let t = std::time::Instant::now();
        let _ = sex_html::styles_at(&script.page().dom, &sheet_refs, w, h, 0, &mut tl);
        eprintln!("restyle {} ms", t.elapsed().as_millis());
    }
    let pt = std::time::Instant::now();
    for sh in &sheets { let _ = sex_html::css::parse_sheet(sh, w); }
    eprintln!("parsing the {} sheets alone: {} ms ({} bytes)", sheets.len(), pt.elapsed().as_millis(), sheets.iter().map(|s| s.len()).sum::<usize>());
    // SITE_RELAYOUT=N: lay out N more times (for profiling).
    for _ in 0..std::env::var("SITE_RELAYOUT").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0) {
        let t = std::time::Instant::now();
        let _ = sex_html::layout::layout_in(&script.page().dom, &styles, w, h, &mut fonts);
        eprintln!("relayout {} ms", t.elapsed().as_millis());
    }
    let page = sex_html::layout::layout_in(&script.page().dom, &styles, w, h, &mut fonts);
    eprintln!("styles {} ms, styles+layout {} ms, nodes {}", styled, lt.elapsed().as_millis(), script.page().dom.nodes.len());
    eprintln!("{} items, {} links, height {}, {} sheets", page.items.len(), page.links.len(), page.height, sheets.len());
    // SITE_SCROLL=N: paint N frames while scrolling down (what a held Page Down costs).
    if let Some(n) = std::env::var("SITE_SCROLL").ok().and_then(|v| v.parse::<i32>().ok()) {
        let mut buf = vec![0u32; (w * h) as usize];
        let (mut worst, mut sum) = (0u128, 0u128);
        for i in 0..n {
            let scroll = (i * 120).min((page.height - h).max(0));
            let t = std::time::Instant::now();
            sex_web::paint(&page, &mut fonts, &mut sex_web::Target { pixels: &mut buf, width: w, height: h, scroll, top: 0, premul: false, clip: None, stride: w }, None);
            let us = t.elapsed().as_micros();
            worst = worst.max(us); sum += us;
        }
        eprintln!("scroll paint: {} frames, mean {:.1} ms, worst {:.1} ms at {}x{}", n, sum as f64 / n as f64 / 1000.0, worst as f64 / 1000.0, w, h);
    }
    if let Some(out) = out {
        let mut buf = vec![0u32; (w * h) as usize];
        sex_web::paint(&page, &mut fonts, &mut sex_web::Target { pixels: &mut buf, width: w, height: h, scroll: 0, top: 0, premul: false, clip: None, stride: w }, None);
        let mut bytes = format!("P6 {w} {h} 255\n").into_bytes();
        for p in &buf { bytes.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]); }
        std::fs::write(out, bytes).unwrap();
    }
}
