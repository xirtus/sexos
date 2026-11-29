// SPDX-License-Identifier: GPL-3.0-only
//! Vegavis, the SexOS assistant. Chats with Zebra (`zebra serve`) or any
//! OpenAI-compatible server: streamed answers with folded reasoning, Markdown, tool
//! calls that ask before they write or run, chats kept in Vegavis's own folder, and
//! Save, Save As and Open through Loom. The core (protocol, agent loop, chat files) is
//! github.com/xirtus/Vegavis; this is the window. Keys are in `app.rs`.
//!
//! `run +net vegavis` on SexOS. On a host, `cargo run -p vegavis -- shot.png` paints a
//! sample chat into a PNG (the same drawing the program does).
mod app;
mod md;
mod net;
mod platform;
mod store;

#[cfg(target_os = "hermit")]
fn main() {
    let mut app = app::App::new(true);
    platform::log(&format!("[vegavis.start] args={:?}", std::env::args().skip(1).collect::<Vec<_>>()));
    // `vegavis --server=http://HOST:PORT/v1 [--model=ID] [CHAT.vegavis]`: the OTA test
    // and Spindle can point it at a server without opening Settings.
    for a in std::env::args().skip(1) {
        if let Some(url) = a.strip_prefix("--server=") { app.set_server(url); }
        else if let Some(m) = a.strip_prefix("--model=") { app.settings.model = m.into(); let _ = app.settings.save(); }
        else if !a.starts_with("--") { app.open_path(&a); }
    }
    let options = sex_egui::Options::new("Vegavis");
    sex_egui::run_ui(options, move |ui| app.ui(ui));
}

#[cfg(not(target_os = "hermit"))]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = args.get(1).cloned().unwrap_or_else(|| "vegavis.png".into());
    let which = args.get(2).cloned().unwrap_or_else(|| "chat".into());
    let (w, h) = (1280usize, 800usize);
    let dir = std::env::temp_dir().join(format!("vegavis-shot-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::env::set_current_dir(&dir);
    // `live URL QUESTION`: ask a real server through the window's own path (worker
    // thread, streaming, agent loop), then paint the answer.
    let live = which == "live";
    if live { let _ = std::fs::write("settings.json", format!("{{\"endpoint\":\"{}\",\"max_tokens\":24}}", args.get(3).cloned().unwrap_or_default())); }
    let mut a = app::App::new(live);
    if which == "chat" { sample(&mut a); }
    let ctx = sex_egui::new_context();
    let mut painter = sex_egui::Painter::new();
    let mut pixels = vec![0u32; w * h];
    if live {
        let started = std::time::Instant::now();
        let mut asked = false;
        let mut frames = 0u32;
        while started.elapsed().as_secs() < 60 {
            let t = started.elapsed().as_secs_f64();
            let out = ctx.run_ui(sex_egui::raw_input(w, h, 1.0, 1.0, t, vec![]), |ui| a.ui(ui));
            painter.paint(&ctx, out, &mut sex_egui::raster::Target { pixels: &mut pixels, width: w, height: h, stride: w });
            frames += 1;
            if !asked && !a.models.is_empty() { a.composer = args.get(4).cloned().unwrap_or_else(|| "Hello".into()); a.send(); asked = true; }
            if asked && !a.is_busy() { break; }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let e = a.entries.iter().find(|e| Some(e.id) == a.current);
        eprintln!("[live] server={} frames={frames} models={:?} messages={:?}", a.server, a.models.iter().map(|m| &m.id).collect::<Vec<_>>(), e.map(|e| e.chat.messages.iter().map(|m| (m.role.name(), m.content.chars().take(40).collect::<String>())).collect::<Vec<_>>()));
    }
    for i in 0..4 {
        let out = ctx.run_ui(sex_egui::raw_input(w, h, 1.0, 1.0, i as f64 * 0.1, vec![]), |ui| a.ui(ui));
        painter.paint(&ctx, out, &mut sex_egui::raster::Target { pixels: &mut pixels, width: w, height: h, stride: w });
    }
    let file = std::fs::File::create(&out).expect("create");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    let mut writer = enc.write_header().unwrap();
    let bytes: Vec<u8> = pixels.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    writer.write_image_data(&bytes).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    eprintln!("wrote {out}");
}

#[cfg(not(target_os = "hermit"))]
fn sample(a: &mut app::App) {
    use vegavis_core::chat::{Message, Role, ToolCall};
    a.models = vec![vegavis_core::openai::ModelInfo { id: "qwen3-8b-q4_k_m".into(), owned_by: "zebra".into() }];
    for (title, q) in [("Trip to Mexico City", "Plan a three-day trip"), ("Rust lifetimes", "Explain lifetimes"), ("Dinner invitation", "Write a note")] {
        let id = a.new_chat();
        let e = a.entries.iter_mut().find(|e| e.id == id).unwrap();
        e.chat.title = title.into();
        e.chat.messages.push(Message::new(Role::User, q));
        a.current = None;
    }
    let id = a.new_chat();
    let e = a.entries.iter_mut().find(|e| e.id == id).unwrap();
    e.chat.model = "qwen3-8b-q4_k_m".into();
    e.chat.messages.push(Message::new(Role::User, "How much is 15% of 2,340 per month over a year?"));
    let mut m = Message::new(Role::Assistant, "");
    m.reasoning = "I'll use the calculator, then write the file.".into();
    m.tool_calls.push(ToolCall { id: "c1".into(), name: "calculate".into(), arguments: "{\"expression\":\"2340 * 0.15 / 12\"}".into() });
    e.chat.messages.push(m);
    e.chat.messages.push(Message::tool_result("c1", "29.25"));
    e.chat.messages.push(Message::new(Role::Assistant, "**15% of 2,340** is **351**, which over 12 months is:\n\n- **29.25** per month\n- **351** for the year\n\n```text\n2340 \u{00d7} 0.15 / 12 = 29.25\n```"));
    e.chat.messages.push(Message::new(Role::User, "Thanks! Now write a haiku about the x17."));
    e.chat.messages.push(Message::new(Role::Assistant, "Fans hum, keys glow red,\nseventeen inches of night\u{2014}\nthe kernel wakes up.\n\n> Written with *Zebra* on your RTX 3070."));
}
