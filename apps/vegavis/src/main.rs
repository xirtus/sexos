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
pub(crate) mod context_budget;
pub(crate) mod gguf_loader;
mod hub;
mod md;
mod net;
mod platform;
mod qlue;
pub(crate) mod quant_matmul;
pub(crate) mod skills;
mod soma;
pub(crate) mod store;
pub(crate) mod tool_planner;

#[cfg(target_os = "hermit")]
fn main() {
    platform::log(&format!("[vegavis.start] args={:?}", std::env::args().skip(1).collect::<Vec<_>>()));
    let options = sex_egui::Options::new("Vegavis");
    // The window paints before anything else happens: reading the chats and starting
    // the network threads come on the next frame, so a busy computer (a model reading
    // a prompt on every core) shows "Starting…" instead of a blank window.
    let mut app: Option<app::App> = None;
    let mut painted = false;
    sex_egui::run_ui(options, move |ui| {
        match app.as_mut() {
            Some(a) => a.ui(ui),
            None if !painted => {
                painted = true;
                ui.centered_and_justified(|ui| ui.label(egui::RichText::new("Starting Vegavis\u{2026}").size(16.0)));
                ui.ctx().request_repaint();
            }
            None => {
                let started = std::time::Instant::now();
                let mut a = app::App::new(true);
                // `vegavis --server=http://HOST:PORT/v1 [--model=ID] [CHAT.vegavis]`: the OTA
                // test and Spindle can point it at a server without opening Settings.
                for arg in std::env::args().skip(1) {
                    if let Some(url) = arg.strip_prefix("--server=") { a.set_server(url); }
                    else if let Some(m) = arg.strip_prefix("--model=") { a.settings.model = m.into(); let _ = a.settings.save(); }
                    else if !arg.starts_with("--") { a.open_path(&arg); }
                }
                platform::log(&format!("[vegavis.ready] ms={}", started.elapsed().as_millis()));
                ui.ctx().request_repaint();
                app = Some(a);
            }
        }
    });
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
    if live {
        // VEGAVIS_MCP=URL adds a tool server; VEGAVIS_MCP_CALL="TOOL {json}" runs one of its tools.
        let mcp = std::env::var("VEGAVIS_MCP").map(|u| format!(",\"mcp\":[{{\"name\":\"test\",\"url\":\"{u}\"}}]")).unwrap_or_default();
        // VEGAVIS_LUGOSI=URL|TOKEN adds a Lugosi control plane instead.
        // VEGAVIS_PAIR=1 adds Kaleidoscope (unpaired) and pairs with it.
        let mcp = if std::env::var("VEGAVIS_PAIR").is_ok() { format!(",\"mcp\":[{{\"name\":\"{}\",\"url\":\"{}\"}}]", store::KALEIDOSCOPE, store::KALEIDOSCOPE_URL) } else { mcp };
        let mcp = std::env::var("VEGAVIS_LUGOSI").map(|l| { let (u, t) = l.split_once('|').unwrap_or((&l, "")); format!(",\"mcp\":[{{\"name\":\"lugosi\",\"url\":\"{u}\",\"key\":\"{t}\",\"kind\":\"lugosi\"}}]") }).unwrap_or(mcp);
        // VEGAVIS_SECRETS=JSON writes secrets.json (the vault) for the run.
        if let Ok(v) = std::env::var("VEGAVIS_SECRETS") { let _ = std::fs::write("secrets.json", v); }
        // VEGAVIS_PROVIDER="NAME|KIND|URL|KEY" adds a provider and asks its first model.
        let provider = std::env::var("VEGAVIS_PROVIDER").map(|p| {
            let f: Vec<&str> = p.split('|').collect();
            format!(",\"providers\":[{{\"name\":\"{}\",\"kind\":\"{}\",\"url\":\"{}\",\"key\":\"{}\"}}]", f[0], f.get(1).unwrap_or(&""), f.get(2).unwrap_or(&""), f.get(3).unwrap_or(&""))
        }).unwrap_or_default();
        let _ = std::fs::write("settings.json", format!("{{\"endpoint\":\"{}\",\"max_tokens\":24{mcp}{provider}}}", args.get(3).cloned().unwrap_or_default()));
    }
    let mut a = app::App::new(live);
    if which == "chat" || (live && std::env::var("VEGAVIS_SAMPLE_CHAT").is_ok()) { sample(&mut a); }
    if which == "project" { project_sample(&mut a, &dir); }
    if which == "settings" {
        sample(&mut a);
        std::fs::create_dir_all("skills/pdf-forms").unwrap();
        std::fs::write("skills/pdf-forms/SKILL.md", "---\nname: pdf-forms\ndescription: Fill in PDF forms field by field, then check every required field.\n---\nSteps...").unwrap();
        std::fs::create_dir_all("skills/release-notes").unwrap();
        std::fs::write("skills/release-notes/SKILL.md", "---\nname: release-notes\ndescription: Write release notes from a list of merged changes, grouped by what people notice.\n---\nSteps...").unwrap();
        a.settings.mcp = vec![store::McpServer { name: "github".into(), url: "http://192.168.1.177:8931/mcp".into(), key: "x".into(), enabled: true, lugosi: false }, store::McpServer { name: "lugosi".into(), url: "http://100.64.0.1:3001".into(), key: "t".into(), enabled: true, lugosi: true }];
        a.settings.providers = vec![
            store::Provider { name: "Anthropic".into(), kind: vegavis_core::provider::Kind::Anthropic, url: "https://api.anthropic.com/v1".into(), key: "sk-ant-x".into(), enabled: true },
            store::Provider { name: "Ollama on the Mac".into(), kind: vegavis_core::provider::Kind::OpenAi, url: "http://192.168.1.177:11434/v1".into(), key: String::new(), enabled: true },
        ];
        a.sample_settings();
    }
    if which == "soul" {
        sample(&mut a);
        let _ = std::fs::write("MEMORY.md", "# Memory\n\n- 2026-11-28: Andreas uses an Alienware x17 R1 with an RTX 3070.\n- 2026-11-29: Andreas likes app icons white on black.\n- 2026-11-29: Says \"graft\" for install and \"prune\" for remove.\n");
        a.sample_soul_editor(vegavis_core::soul::MEMORY);
    }
    if which == "sessions" {
        sample(&mut a);
        for e in a.entries.iter_mut().skip(2).take(1) { e.chat.pinned = true; }
        a.sample_settings();
    }
    if which == "models" {
        use vegavis_core::hub::{File, Repo};
        sample(&mut a);
        a.sample_usage(5_210, 640, 9.0);
        let gb = 1u64 << 30;
        a.hub.open = true;
        a.hub.query = "qwen3 8b".into();
        a.hub.repos = [("bartowski/Qwen_Qwen3-8B-GGUF", 412_000, 96), ("unsloth/Qwen3-8B-GGUF", 388_000, 210), ("Qwen/Qwen3-8B-GGUF", 251_000, 180), ("lmstudio-community/Qwen3-8B-GGUF", 120_400, 31), ("mradermacher/Qwen3-8B-i1-GGUF", 18_300, 7)]
            .iter().map(|(id, d, l)| Repo { id: (*id).into(), downloads: *d, likes: *l }).collect();
        a.hub.repo = "unsloth/Qwen3-8B-GGUF".into();
        a.hub.files = [("Q2_K", 3.06), ("Q3_K_M", 3.84), ("IQ4_XS", 4.26), ("Q4_K_M", 4.68), ("Q5_K_M", 5.45), ("Q6_K", 6.26), ("Q8_0", 8.11), ("BF16", 15.26), ("F32", 30.5)]
            .iter().map(|(q, g)| File { path: format!("Qwen3-8B-{q}.gguf"), size: (*g * gb as f64) as u64, quant: (*q).into() }).collect();
        std::fs::create_dir_all("models").unwrap();
        let f = std::fs::File::create("models/unsloth--Qwen3-8B-GGUF--Qwen3-8B-Q4_K_M.gguf").unwrap();
        f.set_len(a.hub.files[3].size).unwrap();
        a.hub.download = Some(hub::Download { repo: a.hub.repo.clone(), path: "Qwen3-8B-Q6_K.gguf".into(), size: a.hub.files[5].size, done: a.hub.files[5].size * 37 / 100, total: Some(a.hub.files[5].size), cancel: Default::default() });
        a.sample_effort("high");
        a.hub.open = std::env::var("VEGAVIS_HUB_CLOSED").is_err();
    }
    if which == "soma" {
        // VEGAVIS_SOMA=FOLDER opens that bundle (soma's packages/soma-contract/examples/demo.soma).
        sample(&mut a);
        a.sample_usage(5_210, 640, 9.0);
        if let Ok(path) = std::env::var("VEGAVIS_SOMA") {
            a.soma.load_now(&path);
            // VEGAVIS_SOMA_LIVE=N makes epoch N live first (on a copy!); VEGAVIS_SOMA_PROBE routes a prompt.
            let live = std::env::var("VEGAVIS_SOMA_LIVE").ok().and_then(|n| n.parse().ok());
            a.soma.sample(live, &std::env::var("VEGAVIS_SOMA_PROBE").unwrap_or_default());
            let first = a.soma.state.as_ref().and_then(|s| s.as_ref().ok()).and_then(|v| v.bundle.crafts.first().cloned());
            if let (Some(c), Some(id)) = (first, a.current) {
                let e = a.entries.iter_mut().find(|e| e.id == id).unwrap();
                e.chat.crafts.push(vegavis_core::chat::CraftMount { id: c.hash, scale: 0.8, name: c.name });
            }
        }
        a.soma.open = std::env::var("VEGAVIS_SOMA_CLOSED").is_err();
    }
    let ctx = sex_egui::new_context();
    let mut painter = sex_egui::Painter::new();
    let mut pixels = vec![0u32; w * h];
    if live {
        let started = std::time::Instant::now();
        let mut asked = false;
        let mut typed = false;
        let mut frames = 0u32;
        while started.elapsed().as_secs() < 60 {
            let t = started.elapsed().as_secs_f64();
            let out = ctx.run_ui(sex_egui::raw_input(w, h, 1.0, 1.0, t, vec![]), |ui| a.ui(ui));
            painter.paint(&ctx, out, &mut sex_egui::raster::Target { pixels: &mut pixels, width: w, height: h, stride: w });
            frames += 1;
            if let Ok(addr) = std::env::var("VEGAVIS_TYPE_SERVER") { if !typed { typed = a.sample_type_server(&addr); } }
            let ready = if std::env::var("VEGAVIS_PROVIDER").is_ok() { a.sample_provider_ready() } else { !a.models.is_empty() };
            if !asked && ready {
                // VEGAVIS_VOICE="STT|TTS" asks out loud instead (the recording is VEGAVIS_MIC_WAV).
                if let Ok(v) = std::env::var("VEGAVIS_VOICE") {
                    let (stt, tts) = v.split_once('|').unwrap_or((&v, ""));
                    a.settings.voice_provider = a.settings.providers.first().map(|p| p.name.clone()).unwrap_or_default();
                    (a.settings.stt_model, a.settings.tts_model) = (stt.into(), tts.into());
                    a.talk();
                    for _ in 0..3 { let out = ctx.run_ui(sex_egui::raw_input(w, h, 1.0, 1.0, t, vec![]), |ui| a.ui(ui)); painter.paint(&ctx, out, &mut sex_egui::raster::Target { pixels: &mut pixels, width: w, height: h, stride: w }); }
                    a.talk();
                    eprintln!("[live] voice {}", a.sample_voice_state());
                } else { a.composer = args.get(4).cloned().unwrap_or_else(|| "Hello".into()); a.send(); }
                asked = true;
            }
            if std::env::var("VEGAVIS_APPROVE").is_ok() { a.sample_approve(); }
            let pairing = std::env::var("VEGAVIS_PAIR").is_ok() && a.sample_pair(frames == 1);
            if asked && !a.is_busy() && !a.sample_voice_busy() && !pairing && (std::env::var("VEGAVIS_PAIR").is_err() || frames > 40) {
                if let (Ok(c), false) = (std::env::var("VEGAVIS_MCP_CALL"), a.sample_mcp_done()) {
                    let (tool, args) = c.split_once(' ').unwrap_or((&c, "{}"));
                    if a.sample_mcp_call(tool, args) { continue; }
                }
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        eprintln!("[live] mcp {}", a.mcp_summary());
        eprintln!("[live] voice state {:?}", a.sample_voice_state());
        eprintln!("[live] pairing {:?} settings.json kaleidoscope key set: {}", a.sample_pairing(), std::fs::read_to_string("settings.json").unwrap_or_default().contains("k-token-123"));
        let e = a.entries.iter().find(|e| Some(e.id) == a.current);
        eprintln!("[live] server={} frames={frames} models={:?} messages={:?}", a.server, a.models.iter().map(|m| &m.id).collect::<Vec<_>>(), e.map(|e| e.chat.messages.iter().map(|m| (m.role.name(), m.content.chars().take(60).collect::<String>())).collect::<Vec<_>>()));
    }
    for i in 0..8 {
        // VEGAVIS_SCROLL=PIXELS scrolls what is under the middle of the screen (long windows).
        let scroll = std::env::var("VEGAVIS_SCROLL").ok().and_then(|v| v.parse::<f32>().ok()).filter(|_| i == 4);
        let events = scroll.map(|y| vec![egui::Event::PointerMoved(egui::pos2(w as f32 / 2.0, h as f32 / 2.0)), egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -y), modifiers: Default::default(), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown }]).unwrap_or_default();
        let out = ctx.run_ui(sex_egui::raw_input(w, h, 1.0, 1.0, i as f64 * 0.1, events), |ui| a.ui(ui));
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
    a.models = vec![vegavis_core::openai::ModelInfo { id: "qwen3-8b-q4_k_m".into(), owned_by: "zebra".into(), context: 32768 }];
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

/// A chat working in a project folder: a search, an edit already made (its diff), and
/// a second edit waiting for the person's OK.
#[cfg(not(target_os = "hermit"))]
fn project_sample(a: &mut app::App, dir: &std::path::Path) {
    use vegavis_core::chat::{Message, Role, ToolCall};
    let proj = dir.join("trip-planner");
    std::fs::create_dir_all(proj.join("src")).unwrap();
    std::fs::write(proj.join("src/main.rs"), "fn main() {\n    let days = 3;\n    println!(\"Planning {} days\", days);\n    // TODO: budget\n}\n").unwrap();
    std::fs::write(proj.join("README.md"), "# Trip planner\n\nPlans a short trip.\n").unwrap();
    a.models = vec![vegavis_core::openai::ModelInfo { id: "llama-3.2-3b-instruct-q4_k_m".into(), owned_by: "zebra".into(), context: 32768 }];
    let id = a.new_chat();
    let e = a.entries.iter_mut().find(|e| e.id == id).unwrap();
    e.chat.title = "Add a budget to the trip planner".into();
    e.chat.project = proj.to_string_lossy().into_owned();
    e.chat.messages.push(Message::new(Role::User, "Add a daily budget to the planner and print the total."));
    a.sample_begin(id, "Add a daily budget to the planner and print the total.");
    let calls = [
        ("c1", "search_files", "{\"pattern\":\"todo\"}"),
        ("c2", "edit_file", "{\"path\":\"src/main.rs\",\"old_text\":\"    // TODO: budget\\n\",\"new_text\":\"    let per_day = 120.0;\\n    println!(\\\"Budget: {:.2}\\\", per_day * days as f64);\\n\"}"),
    ];
    let mut m = Message::new(Role::Assistant, "");
    m.reasoning = "Find the TODO, then replace it with the budget lines.".into();
    for (cid, name, args) in calls { m.tool_calls.push(ToolCall { id: cid.into(), name: name.into(), arguments: args.into() }); }
    a.entries.iter_mut().find(|e| e.id == id).unwrap().chat.messages.push(m);
    for (cid, name, args) in calls {
        let out = a.sample_run(id, name, args);
        a.entries.iter_mut().find(|e| e.id == id).unwrap().chat.messages.push(Message::tool_result(cid, &out));
    }
    let e = a.entries.iter_mut().find(|e| e.id == id).unwrap();
    let mut m = Message::new(Role::Assistant, "Done: `src/main.rs` now prints a **$360.00** budget for 3 days. I'll note it in the README too.");
    m.tool_calls.push(ToolCall { id: "c3".into(), name: "edit_file".into(), arguments: "{\"path\":\"README.md\",\"old_text\":\"Plans a short trip.\",\"new_text\":\"Plans a short trip and its daily budget.\"}".into() });
    e.chat.messages.push(m);
    a.sample_wait(id, ToolCall { id: "c3".into(), name: "edit_file".into(), arguments: "{\"path\":\"README.md\",\"old_text\":\"Plans a short trip.\",\"new_text\":\"Plans a short trip and its daily budget.\"}".into() });
}
