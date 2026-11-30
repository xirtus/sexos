//! Runs a saved web page the way the Web program loads it, for finding what breaks on
//! real sites: `cargo run -p sex-web --example site -- ROOT URL [out.ppm width height]`.
//! Every address is read from ROOT/HOST/PATH (the query left out; `index.html` for a
//! path ending in `/`); a missing file is a failed load. Scripts run in the program's
//! order (classic, then deferred and module scripts, with their imports), timers run
//! until the page is quiet, and the console, the modules loaded and the layout are printed.
use sex_web::{sex_html, Fonts};
use std::path::{Path, PathBuf};

fn clock() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
}

fn file_for(root: &Path, url: &str) -> Option<PathBuf> {
    let rest = url.split_once("://")?.1;
    let rest = rest.split(['?', '#']).next()?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let mut p = root.join(host).join(path);
    if path.is_empty() || path.ends_with('/') { p = p.join("index.html"); }
    Some(p)
}

fn load(root: &Path, url: &str) -> Option<Vec<u8>> { std::fs::read(file_for(root, url)?).ok() }

/// One request on the real network (curl), for SITE_LIVE runs.
fn live(url: &str, ask: &sex_js::FetchAsk) -> (u16, Vec<u8>) {
    let dir = std::env::temp_dir();
    let (body_file, out_file) = (dir.join(format!("site-body-{}", ask.id)), dir.join(format!("site-out-{}", ask.id)));
    let mut c = std::process::Command::new("curl");
    c.args(["-sS", "--compressed", "-o"]).arg(&out_file).args(["-w", "%{http_code}", "-X", if ask.method.is_empty() { "GET" } else { &ask.method }]);
    c.args(["-A", "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36"]);
    for (k, v) in ask.header_pairs() { c.arg("-H").arg(format!("{k}: {v}")); }
    if !ask.body.is_empty() { std::fs::write(&body_file, &ask.body).unwrap(); c.arg("--data-binary").arg(format!("@{}", body_file.display())); }
    c.arg(url);
    let _ = std::fs::remove_file(&out_file);
    let out = c.output().ok();
    let status = out.as_ref().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok()).unwrap_or(0);
    let body = std::fs::read(&out_file).unwrap_or_default();
    eprintln!("live {status} {} bytes {} {url}", body.len(), if ask.method.is_empty() { "GET" } else { &ask.method });
    if status == 0 || status >= 400 {
        eprintln!("  live reply: {} | curl: {}", String::from_utf8_lossy(&body[..body.len().min(400)]).replace('\n', " "), out.map(|o| String::from_utf8_lossy(&o.stderr).into_owned()).unwrap_or_default());
        if !ask.body.is_empty() { eprintln!("  asked with: {} | {}", ask.headers.replace('\n', " ; "), String::from_utf8_lossy(&ask.body[..ask.body.len().min(600)])); }
    }
    (status, body)
}

/// Prefer the saved script; live replay can fetch imports discovered during evaluation.
fn load_script(root: &Path, url: &str) -> Option<Vec<u8>> {
    load(root, url).or_else(|| {
        if std::env::var_os("SITE_LIVE").is_none() || !(url.starts_with("https://") || url.starts_with("http://")) {
            return None;
        }
        let (status, body) = live(url, &sex_js::FetchAsk { url: url.into(), ..Default::default() });
        (200..300).contains(&status).then_some(body)
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = PathBuf::from(&args[0]);
    let url = args[1].clone();
    let num = |i: usize, d: i32| args.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
    let (w, h) = (num(3, 410), num(4, 330));
    let html = String::from_utf8_lossy(&load(&root, &url).expect("page")).into_owned();
    let dom = sex_html::parse::parse(&html);
    let mut fonts = Fonts::new().unwrap();
    let sheets: Vec<String> = sex_html::stylesheet_links(&dom).iter()
        .filter_map(|l| sex_html::url::resolve(&url, l)).filter_map(|u| load(&root, &u)).map(|b| String::from_utf8_lossy(&b).into_owned()).collect();
    for src in sex_html::image_sources(&dom) {
        if let Some(bytes) = sex_html::url::resolve(&url, src).and_then(|u| load(&root, &u)) { fonts.add_picture(src, &bytes, (w - 16) as usize, 2000); }
    }
    // The program's script order: classic now, then deferred (defer and modules).
    let (mut now, mut later) = (Vec::new(), Vec::new());
    let mut map: Vec<(String, String)> = Vec::new();
    for n in dom.descendants(0) {
        if dom.tag(n) != Some("script") { continue; }
        let ty = dom.attr(n, "type").unwrap_or("").trim().to_ascii_lowercase();
        let module = ty == "module";
        if ty == "importmap" { map.extend(sex_js::document::import_map(&url, &dom.text_content(n))); continue; }
        if !(ty.is_empty() || ty.contains("javascript") || module || ty.contains("ecmascript")) { continue; }
        if !module && dom.attr(n, "nomodule").is_some() { continue; }
        let deferred = module || (dom.attr(n, "defer").is_some() && dom.attr(n, "src").is_some());
        let item = match dom.attr(n, "src") {
            Some(src) => {
                let Some(abs) = sex_html::url::resolve(&url, src) else { continue };
                match load_script(&root, &abs) { Some(b) => (String::from_utf8_lossy(&b).into_owned(), abs, module), None => { eprintln!("script missing: {abs}"); continue } }
            }
            None => (dom.text_content(n), format!("{}#script{}", url, now.len() + later.len() + 1), module),
        };
        if deferred { later.push(item) } else { now.push(item) }
    }
    now.extend(later);
    let mut doc = sex_js::Document::new(dom, &url, (w, h), clock);
    doc.measure = sex_web::canvas::measure_css;
    doc.pictures = fonts.images.clone();
    let canvases = sex_web::canvas::PageCanvases::new();
    canvases.connect(&mut doc);
    doc.import_map = map;
    let mut script = sex_js::Script::new(doc, sex_js::Limits::default()).unwrap();
    let started = std::time::Instant::now();
    // SITE_PRE=file.js runs before the page's own scripts (to hook or trace them).
    if let Ok(pre) = std::env::var("SITE_PRE") { let _ = script.eval(&std::fs::read_to_string(pre).unwrap(), "pre.js"); }
    for (src, name, module) in &now {
        let t = std::time::Instant::now();
        let r = if *module {
            for _ in 0..64 {
                let need = script.module_needs(src, name).unwrap();
                if need.is_empty() { break; }
                for u in need {
                    let body = load_script(&root, &u);
                    eprintln!("module {} {u}", if body.is_some() { "ok" } else { "MISSING" });
                    let failed = sex_js::document::failed_module(&u);
                    script.page_mut().modules.insert(u, body.map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or(failed));
                }
            }
            script.eval_module(src, name)
        } else { script.eval(src, name) };
        eprintln!("ran {} {:?} in {} ms: {}", if *module { "module" } else { "script" }, r.err(), t.elapsed().as_millis(), name.chars().take(120).collect::<String>());
    }
    script.dispatch("ready").unwrap();
    // Timers, frames and fetches (answered from ROOT) for up to two seconds of page time.
    let ticks: usize = std::env::var("SITE_TICKS").ok().and_then(|v| v.parse().ok()).unwrap_or(200);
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
        // Lay out now and then, as the browser does, so scripts see real boxes.
        if t % 40 == 39 {
            let sheet_refs: Vec<&str> = sheets.iter().map(|s| s.as_str()).collect();
            let st = sex_html::styles_at(&script.page().dom, &sheet_refs, w, h, 0, &mut sex_html::Timeline::starting_at(0)).0;
            let laid = sex_html::layout::layout_in(&script.page().dom, &st, w, h, &mut fonts);
            script.page_mut().set_boxes(&laid.boxes);
        }
        let asked = std::mem::take(&mut script.page_mut().fetches);
        for ask in &asked {
            let abs = sex_html::url::resolve(&url, &ask.url).unwrap_or(ask.url.clone());
            let (status, body) = match load(&root, &abs) {
                Some(b) if ask.method.is_empty() || ask.method == "GET" => (200, b),
                // SITE_LIVE=1: what the snapshot lacks (and every POST) goes to the network.
                _ if std::env::var("SITE_LIVE").is_ok() => live(&abs, ask),
                Some(b) => (200, b),
                None => (404, Vec::new()),
            };
            eprintln!("fetch {status} {abs}");
            let n = body.len();
            script.page_mut().keep_body(ask.id, status, body);
            script.dispatch(&format!("fetched\t{}\t{status}\t{n}", ask.id)).unwrap();
        }
        // <script src> the page added (YouTube's player), as Kaleidoscope serves them.
        let classic = std::mem::take(&mut script.page_mut().classic_scripts);
        for ask in classic {
            let abs = sex_html::url::resolve(&url, &ask.url).unwrap_or(ask.url.clone());
            let body = load_script(&root, &abs);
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
                let body = load_script(&root, &u);
                eprintln!("import() module {} {u}", if body.is_some() { "ok" } else { "MISSING" });
                let failed = sex_js::document::failed_module(&u);
                    script.page_mut().modules.insert(u, body.map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or(failed));
            }
            script.modules_ready().unwrap();
        }
        // Pictures: every <img> src (and new Image()) "lands" at once as 100x100,
        // as Kaleidoscope tells the page (load events).
        {
            let doc = script.page_mut();
            let mut srcs: Vec<String> = std::mem::take(&mut doc.picture_asks);
            srcs.extend(sex_html::image_sources(&doc.dom).into_iter().map(String::from));
            srcs.retain(|s| !s.is_empty() && !told.contains(s));
            srcs.sort(); srcs.dedup();
            if !srcs.is_empty() {
                told.extend(srcs.iter().cloned());
                let msg = format!("pictures\n{}", srcs.iter().map(|s| format!("{s}\t1\t100\t100")).collect::<Vec<_>>().join("\n"));
                script.dispatch(&msg).unwrap();
            }
        }
        let next = script.dispatch("tick").unwrap();
        canvases.present(&mut fonts, script.page_mut());
        sex_web::canvas::present_gl(&mut fonts, &mut script.page_mut().gl);
        if next < 0 && script.page().fetches.is_empty() && script.page().modules_wanted.is_empty() { break; }
        std::thread::sleep(std::time::Duration::from_millis(next.clamp(0, 10) as u64));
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
    if let Some(out) = args.get(2) {
        let mut buf = vec![0u32; (w * h) as usize];
        sex_web::paint(&page, &mut fonts, &mut sex_web::Target { pixels: &mut buf, width: w, height: h, scroll: 0, top: 0, premul: false, clip: None, stride: w }, None);
        let mut bytes = format!("P6 {w} {h} 255\n").into_bytes();
        for p in &buf { bytes.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]); }
        std::fs::write(out, bytes).unwrap();
    }
}
