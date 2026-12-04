// SPDX-License-Identifier: GPL-3.0-only
//! The window: Blender's top bar (File, Edit, Render, Window, Help and the
//! workspace tabs), the active workspace's areas, the status bar, popup menus,
//! area-border dragging and the window-level keymap.
use crate::doc::Doc;
use crate::draw::{Align, Painter, Rect};
use crate::editors::{Editor, EditorKind};
use crate::filebrowser::{Chosen, FileBrowser, Purpose};
use crate::input::{Button, Input, Key, Mods};
use crate::screen::{default_workspaces, Border, Workspace};
use crate::theme as t;
use crate::ui::{MenuItem, Op, Popup, Ui, UiState};
use sex_3d::scene::ObjectData;

pub struct App {
    pub doc: Doc,
    pub workspaces: Vec<Workspace>,
    pub active_ws: usize,
    pub painter: Painter,
    pub ui: UiState,
    pub popup: Option<Popup>,
    /// The File Browser dialog (Open, Save As, Import, Export), over everything.
    pub browser: Option<FileBrowser>,
    borders: Vec<Border>,
    dragging_border: Option<Border>,
    /// Area that owns the pointer while one of its modal actions runs.
    captured: Option<u32>,
    /// Asks the program loop to end.
    pub quit: bool,
    /// Operators run since the program loop last drained this (serial record, gates).
    pub op_log: Vec<String>,
}

/// Enter the mode a workspace stands for. Returns true when the mode changed.
pub fn workspace_mode(doc: &mut Doc, name: &str) -> bool {
    use crate::doc::Mode;
    let before = doc.mode;
    let want = match name {
        "Sculpting" => Some("SCULPT"),
        "Texture Paint" => Some("TEXTURE_PAINT"),
        _ if matches!(doc.mode, Mode::Sculpt | Mode::TexturePaint | Mode::VertexPaint) => Some("OBJECT"),
        _ => None,
    };
    if let Some(m) = want {
        let mesh = doc.active().is_some_and(|a| matches!(doc.scene.objects[a].data, sex_3d::scene::ObjectData::Mesh(_)));
        if mesh || m == "OBJECT" {
            crate::rig::mode_set(doc, m);
        }
    }
    doc.mode != before
}

impl App {
    pub fn new(width: usize, height: usize) -> App {
        App {
            doc: Doc::default(),
            workspaces: default_workspaces(),
            active_ws: 0,
            painter: Painter::new(width, height),
            ui: UiState::default(),
            popup: None,
            browser: None,
            borders: Vec::new(),
            dragging_border: None,
            captured: None,
            quit: false,
            op_log: Vec::new(),
        }
    }

    /// Open a scene file (any format sex-3d reads) in place of the current one.
    pub fn open_bytes(&mut self, name: &str, bytes: &[u8], resolver: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<(), String> {
        let doc = if name.ends_with(".poly") || bytes.starts_with(b"polyops ") {
            crate::persist::load(&String::from_utf8_lossy(bytes))?
        } else {
            let fmt = sex_3d::io::Format::from_path(name).or_else(|| sex_3d::io::Format::sniff(bytes)).ok_or_else(|| format!("{name}: unknown file type"))?;
            if fmt == sex_3d::io::Format::Blend {
                let (scene, actions) = sex_3d::io::blend::import_blend_full(bytes)?;
                let mut doc = Doc::new(scene);
                crate::anim::adopt_blend_actions(&mut doc, &actions);
                doc
            } else {
                Doc::new(sex_3d::io::import(bytes, fmt, resolver).map_err(|e| e.to_string())?)
            }
        };
        self.doc = doc;
        self.doc.path = Some(name.to_string());
        self.doc.report = format!("Opened {name}");
        if !name.ends_with(".poly") {
            // Imported files come at any size and place: show all of it.
            self.doc.view_ops.push(Op::new("view3d.view_all"));
        }
        if name.ends_with(".poly") {
            // Disk Cache bakes from the `cache` folder next to the file.
            crate::physics::load_disk_caches(&self.doc);
        }
        Ok(())
    }

    fn layout(&mut self) -> (Rect, Rect, Rect) {
        let full = self.painter.bounds();
        let (top, rest) = full.take_top(t::TOPBAR_H);
        let (status, main) = rest.take_bottom(t::STATUSBAR_H);
        let main = Rect::new(main.x + t::GAP, main.y + t::GAP, main.w - 2 * t::GAP, main.h - 2 * t::GAP);
        self.borders = self.workspaces[self.active_ws].layout(main);
        (top, main, status)
    }

    /// Feed one input event and redraw the window.
    pub fn frame(&mut self, input: Input) {
        if let Input::Resize { width, height } = input {
            self.painter.resize(width, height);
        }
        if let Some(pos) = input.pos() {
            self.ui.mouse = pos;
        }
        crate::anim::tick(&mut self.doc);
        let mut input = Some(input);
        let had_popup = self.popup.is_some();
        let ws_before = self.active_ws;

        // 0. The File Browser is modal.
        if let (Some(b), Some(inp)) = (&mut self.browser, &input) {
            if !matches!(inp, Input::Tick | Input::Resize { .. } | Input::Up { .. }) {
                let (open, chosen) = b.handle(&mut self.painter, inp);
                if !open {
                    self.browser = None;
                }
                if let Some(c) = chosen {
                    self.file_chosen(c);
                }
                input = None;
            }
        }

        // 1. An open menu sees everything first.
        if let (Some(pop), Some(inp)) = (&mut self.popup, &input) {
            if matches!(inp, Input::Down { .. } | Input::Key { .. } | Input::Move { .. }) {
                let (open, op) = pop.handle(&mut self.painter, inp);
                if let Some(op) = op {
                    self.doc.queue.push(op);
                }
                if !open {
                    self.popup = None;
                }
                input = None;
            }
        }

        // 2. Area borders.
        let _ = self.layout();
        match input {
            Some(Input::Down { x, y, button: Button::Left, .. }) => {
                if let Some(b) = self.borders.iter().find(|b| b.rect.contains(x, y)).cloned() {
                    self.dragging_border = Some(b);
                    input = None;
                }
            }
            Some(Input::Move { x, y }) => {
                if let Some(b) = self.dragging_border.clone() {
                    self.workspaces[self.active_ws].drag_border(&b, x, y);
                    input = None;
                }
            }
            Some(Input::Up { button: Button::Left, .. }) if self.dragging_border.is_some() => {
                self.dragging_border = None;
                input = None;
            }
            _ => {}
        }

        // 3. Draw, letting widgets take the event.
        let leftover = self.draw(input);

        // 4. Keys and other unclaimed events go to the area under the pointer,
        //    then to the window keymap.
        if let Some(inp) = leftover {
            let (mx, my) = self.ui.mouse;
            let ws = &mut self.workspaces[self.active_ws];
            let target = self.captured.or_else(|| ws.area_at(mx, my));
            let mut used = false;
            if let Some(id) = target {
                if let Some(area) = ws.area_mut(id) {
                    let r = area.rect;
                    used = area.editor.hotkey(&mut self.doc, &inp, r);
                }
            }
            if !used {
                self.window_keys(&inp);
            }
        }

        // 5. Menus asked for by widgets, and queued operators.
        if let Some(p) = self.ui.open_popup.take() {
            self.popup = Some(p);
        }
        if let Some(p) = self.doc.menu.take() {
            self.popup = Some(p);
        }
        let ran = self.run_queue();
        let ran = crate::anim::tick(&mut self.doc) || ran;
        let ran = crate::python::tick(&mut self.doc) || ran;
        if let Some(name) = self.doc.want_workspace.take() {
            if let Some(i) = self.workspaces.iter().position(|w| w.name == name) {
                self.active_ws = i;
            }
        }
        // Workspaces carry a mode, like Blender's (Sculpting: Sculpt Mode).
        let switched = self.active_ws != ws_before && workspace_mode(&mut self.doc, &self.workspaces[self.active_ws].name);
        // Something changed after the widgets drew: draw again so the screen is current.
        if ran || switched || had_popup != self.popup.is_some() {
            self.draw(None);
            // A menu an editor asked for while handling ops in that redraw.
            if let Some(p) = self.ui.open_popup.take().or_else(|| self.doc.menu.take()) {
                self.popup = Some(p);
            }
        }
        if let Some(p) = &self.popup {
            p.draw(&mut self.painter, self.ui.mouse);
        }
        if let Some(b) = &self.browser {
            b.draw(&mut self.painter, self.ui.mouse);
        }
    }

    /// Open the File Browser in the current file's folder.
    pub fn browse(&mut self, purpose: Purpose) {
        let path = self.doc.path.as_deref().map(std::path::Path::new);
        let dir = path.and_then(|p| p.parent()).filter(|d| !d.as_os_str().is_empty()).map(|d| d.to_path_buf()).or_else(|| std::env::current_dir().ok()).unwrap_or_else(|| "/".into());
        let stem = path.and_then(|p| p.file_stem()).map_or_else(|| "untitled".to_string(), |s| s.to_string_lossy().into_owned());
        let name = match &purpose {
            Purpose::Open | Purpose::Import(_) => String::new(),
            Purpose::SaveAs => format!("{stem}.poly"),
            Purpose::Export(e) => format!("{stem}.{e}"),
        };
        self.popup = None;
        self.browser = Some(FileBrowser::new(purpose, &dir, &name));
    }

    /// Carry out a File Browser choice.
    pub fn file_chosen(&mut self, c: Chosen) {
        let path = c.path.to_string_lossy().into_owned();
        match c.purpose {
            Purpose::Open => open_path(self, &path),
            Purpose::SaveAs => self.save_as(&path),
            Purpose::Import(_) => self.import_path(&path),
            Purpose::Export(ext) => self.export_to(&path, &ext),
        }
    }

    /// File > Import: add a file's objects to the current scene (one undo step).
    pub fn import_path(&mut self, path: &str) {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                self.doc.report = format!("Cannot open {path}: {e}");
                return;
            }
        };
        let Some(fmt) = sex_3d::io::Format::from_path(path).or_else(|| sex_3d::io::Format::sniff(&bytes)) else {
            self.doc.report = format!("{path}: unknown file type");
            return;
        };
        let dir = std::path::Path::new(path).parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let resolve = move |p: &str| std::fs::read(dir.join(p)).ok();
        self.doc.push_undo("Import");
        match sex_3d::io::import_into(&mut self.doc.scene, &bytes, fmt, &resolve) {
            Ok(added) => {
                self.doc.scene.selected = added.clone();
                self.doc.scene.active_object = added.first().copied();
                self.doc.touch();
                self.doc.view_ops.push(Op::new("view3d.view_selected"));
                self.doc.report = format!("Imported {} object{} from {path}", added.len(), if added.len() == 1 { "" } else { "s" });
            }
            Err(e) => {
                self.doc.queue.push(Op::new("ed.undo"));
                self.doc.report = e.to_string();
            }
        }
    }

    /// File > Export to a chosen path.
    fn export_to(&mut self, path: &str, ext: &str) {
        if ext == "blend" {
            return self.save_blend_copy(path);
        }
        let stem = path.strip_suffix(&format!(".{ext}")).unwrap_or(path).to_string();
        let result = match sex_3d::io::Format::from_extension(ext) {
            Some(f) => sex_3d::io::export_files(&self.doc.scene, f, &stem).map_err(|e| e.to_string()),
            None => Err(format!("cannot export .{ext}")),
        };
        match result {
            Ok(files) => {
                for (name, bytes) in &files {
                    if let Err(e) = std::fs::write(name, bytes) {
                        self.doc.report = format!("Cannot write {name}: {e}");
                        return;
                    }
                }
                self.doc.report = format!("Exported \"{}\"", files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>().join(", "));
            }
            Err(e) => self.doc.report = e,
        }
    }

    /// The scene as a .blend file (with its animation), without changing the open file's path.
    fn save_blend_copy(&mut self, path: &str) {
        match std::fs::write(path, self.blend_bytes()) {
            Ok(()) => self.doc.report = format!("Exported \"{path}\""),
            Err(e) => self.doc.report = format!("Cannot write {path}: {e}"),
        }
    }

    fn blend_bytes(&self) -> Vec<u8> {
        let mut scene = self.doc.scene.clone();
        scene.frame_current = self.doc.frame;
        let opts = sex_3d::io::blend::BlendExport { width: self.doc.settings.resolution_x, height: self.doc.settings.resolution_y };
        sex_3d::io::blend::export_blend(&scene, &crate::anim::blend_actions(&self.doc), opts)
    }

    /// Whether an editor in the active workspace wants `Input::Tick` events
    /// (a viewport refining a progressive render).
    pub fn wants_tick(&self) -> bool {
        self.workspaces[self.active_ws].areas().iter().any(|a| a.editor.wants_tick()) || self.doc.python.wants_tick() || crate::physics::pending(&self.doc)
    }

    /// Draw the whole window, returning the event if no widget took it.
    fn draw(&mut self, input: Option<Input>) -> Option<Input> {
        let (top, _main, status) = self.layout();
        let App { painter, ui: st, doc, workspaces, active_ws, captured, .. } = self;
        painter.fill(painter.bounds(), t::AREA_GAP);
        let mut ui = Ui { p: painter, st, input };
        topbar(&mut ui, doc, workspaces, active_ws, top);
        let ws = &mut workspaces[*active_ws];
        *captured = None;
        for area in ws.areas_mut() {
            if area.editor.is_modal() {
                *captured = Some(area.id);
            }
        }
        for area in ws.areas_mut() {
            let r = area.rect;
            area.editor.draw(doc, &mut ui, r, area.id);
        }
        // Every area is a rounded card on the window base, whatever its editor drew.
        for area in ws.areas_mut() {
            ui.p.mask_corners(area.rect, t::AREA_RADIUS, t::AREA_GAP);
        }
        statusbar(&mut ui, doc, status);
        ui.input
    }

    fn window_keys(&mut self, input: &Input) {
        let Input::Key { key, mods, .. } = *input else { return };
        let op = match (key, mods) {
            (Key::Char('z'), Mods::CTRL) => Op::new("ed.undo"),
            (Key::Char('z'), Mods::CTRL_SHIFT) | (Key::Char('y'), Mods::CTRL) => Op::new("ed.redo"),
            (Key::Char('s'), Mods::CTRL) => Op::new("wm.save_mainfile"),
            (Key::Char('s'), Mods::CTRL_SHIFT) => Op::new("wm.save_as_mainfile"),
            (Key::Char('o'), Mods::CTRL) => Op::new("wm.open_mainfile"),
            (Key::Char('n'), Mods::CTRL) => Op::new("wm.read_homefile"),
            (Key::Char('q'), Mods::CTRL) => Op::new("wm.quit_blender"),
            (Key::F(12), Mods::NONE) => Op::new("render.render"),
            (Key::F(12), Mods::CTRL) => Op::new("render.render_animation"),
            (Key::F(3), Mods::NONE) => Op::new("wm.search_menu"),
            (Key::F(9), Mods::NONE) => Op::new("screen.redo_last"),
            (Key::Space, Mods::CTRL) => Op::new("screen.screen_full_area"),
            (Key::PageUp, Mods::CTRL) => Op::with("screen.workspace_cycle", "PREV"),
            (Key::PageDown, Mods::CTRL) => Op::with("screen.workspace_cycle", "NEXT"),
            (Key::Space, Mods::NONE) => Op::new("screen.animation_play"),
            (Key::Left, Mods::SHIFT) => Op::with("screen.frame_jump", "START"),
            (Key::Right, Mods::SHIFT) => Op::with("screen.frame_jump", "END"),
            (Key::Left, Mods::NONE) => Op::with("screen.frame_offset", "-1"),
            (Key::Right, Mods::NONE) => Op::with("screen.frame_offset", "1"),
            (Key::Up, Mods::NONE) => Op::with("screen.keyframe_jump", "NEXT"),
            (Key::Down, Mods::NONE) => Op::with("screen.keyframe_jump", "PREV"),
            (Key::Space, Mods::CTRL_SHIFT) => Op::new("screen.animation_play_reverse"),
            _ => return,
        };
        self.doc.queue.push(op);
    }

    /// Run queued operators; window-level ones here, the rest on the document.
    fn run_queue(&mut self) -> bool {
        let ops: Vec<Op> = core::mem::take(&mut self.doc.queue);
        let ran = !ops.is_empty();
        for op in ops {
            self.op_log.push(if op.arg.is_empty() { op.id.clone() } else { format!("{} {}", op.id, op.arg) });
            match op.id.as_str() {
                "screen.area_type" => {
                    if let Some((id, label)) = op.arg.split_once(':') {
                        if let (Ok(id), Some(kind)) = (id.parse::<u32>(), EditorKind::from_label(label)) {
                            if let Some(a) = self.workspaces[self.active_ws].area_mut(id) {
                                a.editor = Editor::new(kind);
                            }
                        }
                    }
                }
                "screen.screen_full_area" => {
                    let (mx, my) = self.ui.mouse;
                    let ws = &mut self.workspaces[self.active_ws];
                    ws.maximized = if ws.maximized.is_some() { None } else { ws.area_at(mx, my) };
                }
                "screen.workspace_set" => {
                    if let Some(i) = self.workspaces.iter().position(|w| w.name == op.arg) {
                        self.active_ws = i;
                    }
                }
                "screen.workspace_cycle" => {
                    let n = self.workspaces.len();
                    self.active_ws = if op.arg == "PREV" { (self.active_ws + n - 1) % n } else { (self.active_ws + 1) % n };
                }
                "wm.call_menu" => {
                    // ADD:x:y opens the Add menu at a point (Shift+A).
                    let mut parts = op.arg.split(':');
                    if parts.next() == Some("ADD") {
                        let x = parts.next().and_then(|v| v.parse().ok()).unwrap_or(self.ui.mouse.0);
                        let y = parts.next().and_then(|v| v.parse().ok()).unwrap_or(self.ui.mouse.1);
                        let (mx, my) = self.ui.mouse;
                        let _ = (x, y);
                        self.popup = Some(Popup::new("Add", add_menu_items(), mx - 20, my - 10));
                    }
                }
                "wm.read_homefile" => {
                    self.doc = Doc::default();
                    self.doc.report = "New file".into();
                }
                "wm.quit_blender" => self.quit = true,
                // A file never saved has no place yet: Save asks where, as Save As does.
                "wm.save_mainfile" if self.doc.path.is_none() => self.browse(Purpose::SaveAs),
                "wm.save_mainfile" => self.save(None),
                // Save As with a file name: `.blend` writes a .blend file.
                "wm.save_as_mainfile" if !op.arg.is_empty() => self.save_as(&op.arg),
                "wm.save_as_mainfile" => self.browse(Purpose::SaveAs),
                "wm.open_mainfile" if !op.arg.is_empty() => open_path(self, &op.arg.clone()),
                "wm.open_mainfile" => self.browse(Purpose::Open),
                "wm.import" if op.arg.contains('/') => self.import_path(&op.arg.clone()),
                "wm.import" => self.browse(Purpose::Import(op.arg.split(',').filter(|e| !e.is_empty()).map(String::from).collect())),
                "wm.export" => match op.arg.split_once(':') {
                    // `ext:path` exports straight to a path (scripts, gates).
                    Some((ext, path)) => self.export_to(&path.to_string(), &ext.to_string()),
                    None => self.browse(Purpose::Export(op.arg.clone())),
                },
                "render.render" => self.render(),
                "image.browse" => self.doc.show_viewer = op.arg == "Viewer Node",
                "render.render_animation" => self.render_animation(),
                "wm.search_menu" => {
                    let (mx, my) = self.ui.mouse;
                    let mut items = search_items();
                    // Operators scripts and add-ons registered.
                    let script = crate::python::search_items(&self.doc);
                    if !script.is_empty() {
                        items.push(MenuItem::Separator);
                        items.extend(script);
                    }
                    self.popup = Some(Popup::new("Search", items, mx - 100, my - 10));
                }
                _ => self.doc.run(&op),
            }
        }
        ran
    }

    /// Save as Polyamour's own text format (`.poly`, the polyops scene language),
    /// or export to `ext` (glb, gltf, obj, stl, ply).
    fn save(&mut self, ext: Option<String>) {
        let stem = self.doc.path.as_deref().map(|p| p.rsplit_once('.').map_or(p, |x| x.0).to_string()).unwrap_or_else(|| "untitled".into());
        let result: Result<Vec<(String, Vec<u8>)>, String> = match ext.as_deref() {
            None => Ok(vec![(format!("{stem}.poly"), crate::persist::save(&self.doc).into_bytes())]),
            Some(e) => match sex_3d::io::Format::from_extension(e) {
                Some(f) => sex_3d::io::export_files(&self.doc.scene, f, &stem).map_err(|e| e.to_string()),
                None => Err(format!("cannot export .{e}")),
            },
        };
        match result {
            Ok(files) => {
                let mut wrote = Vec::new();
                for (name, bytes) in files {
                    match std::fs::write(&name, &bytes) {
                        Ok(()) => wrote.push(name),
                        Err(e) => {
                            self.doc.report = format!("Cannot write {name}: {e}");
                            return;
                        }
                    }
                }
                if ext.is_none() {
                    self.doc.path = wrote.first().cloned();
                    self.doc.dirty = false;
                    if let Err(e) = crate::physics::write_disk_caches(&self.doc) {
                        self.doc.report = e;
                        return;
                    }
                }
                self.doc.report = format!("Saved \"{}\"", wrote.join(", "));
            }
            Err(e) => self.doc.report = e,
        }
    }

    /// Save under `name`: a .blend file when it ends in `.blend`, Polyamour's
    /// own format otherwise.
    fn save_as(&mut self, name: &str) {
        let bytes = if name.to_ascii_lowercase().ends_with(".blend") {
            self.blend_bytes()
        } else {
            crate::persist::save(&self.doc).into_bytes()
        };
        match std::fs::write(name, &bytes) {
            Ok(()) => {
                self.doc.path = Some(name.to_string());
                self.doc.dirty = false;
                self.doc.report = format!("Saved \"{name}\"");
            }
            Err(e) => self.doc.report = format!("Cannot write {name}: {e}"),
        }
    }

    /// F12: render the active camera's view with the chosen engine and show it in the Rendering workspace.
    fn render(&mut self) {
        // Render Properties (engine, samples, bounces, denoise, clamp) and Output
        // Properties (resolution and %), with render visibility applied.
        let settings = sex_3d::render::RenderSettings { frame: self.doc.frame, ..self.doc.settings.render_settings() };
        let base = self.doc.settings.render_scene(&self.doc.scene);
        let scene = crate::anim::scene_at(&self.doc.anim, &base, self.doc.frame as f32, self.doc.settings.motion_blur);
        sex_3d::physics::update(&scene);
        let settings = crate::seqedit::with_depth(&scene, settings);
        let r = self.doc.settings.render_with_engine(&scene, &settings);
        // Grease Pencil over the render, then the sequencer's output when it is on.
        let r = crate::seqedit::post_render(&scene, self.doc.frame, &settings, r, &|f| crate::anim::scene_at(&self.doc.anim, &base, f as f32, self.doc.settings.motion_blur));
        let n = r.passes.len();
        let passes = match n {
            0 => String::new(),
            1 => ", 1 pass".to_string(),
            n => format!(", {n} passes"),
        };
        let (w, h, samples) = (r.color.width, r.color.height, r.samples);
        self.doc.render = Some(r.color.clone());
        let comp = crate::compositing::apply(&mut self.doc, &r);
        self.doc.report = format!("Rendered {w}x{h}, {samples} samples{passes}{comp}");
        self.doc.want_workspace = Some("Rendering".into());
    }

    /// Ctrl F12: render the frame range (Output Properties), writing each
    /// frame as `<output path><frame>.png`, colour managed as on screen.
    fn render_animation(&mut self) {
        let d = &self.doc;
        let base = d.settings.render_scene(&d.scene);
        let settings = crate::seqedit::with_depth(&base, d.settings.render_settings());
        let cm = d.settings.color_management();
        let motion = d.settings.motion_blur;
        let frames: Vec<i32> = (d.scene.frame_start..=d.scene.frame_end).step_by(d.settings.frame_step.max(1) as usize).collect();
        let stem = if d.settings.output_path.is_empty() { "/tmp/".to_string() } else { d.settings.output_path.clone() };
        let (mut written, mut error, mut last, mut viewer) = (Vec::new(), None, None, None);
        let anim = &d.anim;
        let mut comp_scene = d.scene.clone();
        crate::compositing::sync_passes(&mut comp_scene, settings.passes);
        let pct = d.settings.resolution_pct as f32 / 100.0;
        d.settings.render_frames(
            frames.iter().copied(),
            &settings,
            |f| {
                let s = crate::anim::scene_at(anim, &base, f as f32, motion);
                sex_3d::physics::update(&s);
                s
            },
            |f, r| {
                let scene_at = |f: i32| crate::anim::scene_at(anim, &base, f as f32, motion);
                let r = crate::seqedit::post_render(&scene_at(f), f, &settings, r, &scene_at);
                let name = format!("{stem}{f:04}.png");
                // Use Nodes: each frame goes through the compositor.
                let mut color = r.color.clone();
                if let Some(out) = crate::compositing::run(&comp_scene, &r, f, pct) {
                    if let Err(e) = crate::compositing::write_files(&out, &cm) {
                        error = Some(e);
                    }
                    if let Some(c) = out.composite {
                        color = c;
                    }
                    if out.viewer.is_some() {
                        viewer = out.viewer;
                    }
                }
                let png = crate::editors::image::encode_png(color.width, color.height, &sex_3d::render::to_display8(&color, &cm));
                match std::fs::write(&name, png) {
                    Ok(()) => written.push(name),
                    Err(e) => error = Some(format!("Cannot write {name}: {e}")),
                }
                last = Some(color);
                error.is_none()
            },
        );
        if let Some(v) = viewer {
            self.doc.viewer = Some(v);
            self.doc.viewer_gen += 1;
        }
        if let Some(img) = last {
            self.doc.render = Some(img);
            self.doc.want_workspace = Some("Rendering".into());
        }
        self.doc.report = match (error, written.as_slice()) {
            (Some(e), _) => e,
            (None, []) => "No frames to render".into(),
            (None, [one]) => format!("Rendered 1 frame to \"{one}\""),
            (None, w) => format!("Rendered {} frames to \"{}\" .. \"{}\"", w.len(), w[0], w[w.len() - 1]),
        };
    }
}

fn add_menu_items() -> Vec<MenuItem> {
    let p = |l: &str, a: &str| MenuItem::op(l, "", Op::with("mesh.primitive_add", a));
    vec![
        MenuItem::Sub("Mesh".into(), vec![p("Plane", "plane"), p("Cube", "cube"), p("Circle", "circle"), p("UV Sphere", "uv_sphere"), p("Ico Sphere", "ico_sphere"), p("Cylinder", "cylinder"), p("Cone", "cone"), p("Torus", "torus"), MenuItem::Separator, p("Grid", "grid")]),
        MenuItem::op("Empty", "", Op::new("object.empty_add")),
        MenuItem::Sub("Grease Pencil".into(), crate::gpencil::add_menu_items()),
        MenuItem::Separator,
        MenuItem::op("Camera", "", Op::new("object.camera_add")),
        MenuItem::Sub(
            "Light".into(),
            vec![
                MenuItem::op("Point", "", Op::with("object.light_add", "POINT")),
                MenuItem::op("Sun", "", Op::with("object.light_add", "SUN")),
                MenuItem::op("Spot", "", Op::with("object.light_add", "SPOT")),
                MenuItem::op("Area", "", Op::with("object.light_add", "AREA")),
            ],
        ),
    ]
}

/// Open a file from disk, resolving the files it refers to next to it.
pub fn open_path(app: &mut App, path: &str) {
    match std::fs::read(path) {
        Ok(bytes) => {
            let dir = std::path::Path::new(path).parent().map(|p| p.to_path_buf()).unwrap_or_default();
            let resolve = move |p: &str| std::fs::read(dir.join(p)).ok();
            if let Err(e) = app.open_bytes(path, &bytes, &resolve) {
                app.doc.report = e;
            }
        }
        Err(e) => app.doc.report = format!("Cannot open {path}: {e}"),
    }
}

fn search_items() -> Vec<MenuItem> {
    vec![
        MenuItem::op("Add Cube", "", Op::with("mesh.primitive_add", "cube")),
        MenuItem::op("Render Image", "F12", Op::new("render.render")),
        MenuItem::op("Save", "Ctrl S", Op::new("wm.save_mainfile")),
        MenuItem::op("Undo", "Ctrl Z", Op::new("ed.undo")),
        MenuItem::op("Redo", "Shift Ctrl Z", Op::new("ed.redo")),
        MenuItem::op("Photo to Mesh", "", Op::new("object.photo_to_mesh")),
        MenuItem::op("Orient Upright", "", Op::new("object.orient_upright")),
        MenuItem::op("Place on Bed", "", Op::new("object.place_on_bed")),
        MenuItem::op("Scale to Height (50 mm)", "", Op::with("object.scale_to_height_mm", "50")),
        MenuItem::op("Decimate QEM (50%)", "", Op::with("object.decimate_qem", "0.5")),
        MenuItem::op("Inspect Manifold", "", Op::new("object.inspect_manifold")),
        MenuItem::op("Repair for Printing", "", Op::new("object.repair_for_printing")),
        MenuItem::op("Shading: Textured Studio", "", Op::with("view3d.shading_preset", "textured_studio")),
        MenuItem::op("Shading: Clay Matcap", "", Op::with("view3d.shading_preset", "clay_matcap")),
        MenuItem::op("Shading: World Normals", "", Op::with("view3d.shading_preset", "world_normals")),
        MenuItem::op("Shading: Wireframe Overlay", "", Op::with("view3d.shading_preset", "wireframe_overlay")),
        MenuItem::op("Toggle Shadow Catcher", "", Op::new("view3d.shadow_catcher")),
        MenuItem::op("Toggle Turntable Orbit", "", Op::new("view3d.turntable")),
    ]
}

fn file_menu(_d: &Doc) -> Vec<MenuItem> {
    let ex = |l: &str, e: &str| MenuItem::op(l, "", Op::with("wm.export", e));
    let im = |l: &str, e: &str| MenuItem::op(l, "", Op::with("wm.import", e));
    vec![
        MenuItem::op("New", "Ctrl N", Op::new("wm.read_homefile")),
        MenuItem::op("Open...", "Ctrl O", Op::new("wm.open_mainfile")),
        MenuItem::Separator,
        MenuItem::op("Save", "Ctrl S", Op::new("wm.save_mainfile")),
        MenuItem::op("Save As...", "Shift Ctrl S", Op::new("wm.save_as_mainfile")),
        MenuItem::Separator,
        MenuItem::Sub(
            "Import".into(),
            vec![
                im("FBX (.fbx)", "fbx"),
                im("glTF 2.0 (.glb/.gltf)", "glb,gltf"),
                im("Wavefront (.obj)", "obj"),
                im("STL (.stl)", "stl"),
                im("Stanford PLY (.ply)", "ply"),
                im("Blender (.blend)", "blend"),
            ],
        ),
        MenuItem::Sub(
            "Export".into(),
            vec![ex("FBX (.fbx)", "fbx"), ex("glTF 2.0 (.glb)", "glb"), ex("glTF 2.0 (.gltf)", "gltf"), ex("Wavefront (.obj)", "obj"), ex("STL (.stl)", "stl"), ex("Stanford PLY (.ply)", "ply"), ex("Blender (.blend)", "blend")],
        ),
        MenuItem::Separator,
        MenuItem::op("Quit", "Ctrl Q", Op::new("wm.quit_blender")),
    ]
}

fn edit_menu(d: &Doc) -> Vec<MenuItem> {
    let undo = d.undo.undo_label().map(|l| format!("Undo {l}")).unwrap_or_else(|| "Undo".into());
    let redo = d.undo.redo_label().map(|l| format!("Redo {l}")).unwrap_or_else(|| "Redo".into());
    vec![
        MenuItem::op(&undo, "Ctrl Z", Op::new("ed.undo")),
        MenuItem::op(&redo, "Shift Ctrl Z", Op::new("ed.redo")),
        MenuItem::Separator,
        MenuItem::op("Adjust Last Operation", "F9", Op::new("screen.redo_last")),
        MenuItem::op("Menu Search...", "F3", Op::new("wm.search_menu")),
        MenuItem::Separator,
        MenuItem::op("Preferences...", "", Op::with("screen.workspace", "Preferences")),
    ]
}

fn render_menu(_d: &Doc) -> Vec<MenuItem> {
    vec![
        MenuItem::op("Render Image", "F12", Op::new("render.render")),
        MenuItem::op("Render Animation", "Ctrl F12", Op::new("render.render_animation")),
        MenuItem::Separator,
        MenuItem::op("View Render", "F11", Op::with("screen.workspace", "Rendering")),
    ]
}

fn window_menu(_d: &Doc) -> Vec<MenuItem> {
    vec![
        MenuItem::op("Next Workspace", "Ctrl PageDown", Op::with("screen.workspace_cycle", "NEXT")),
        MenuItem::op("Previous Workspace", "Ctrl PageUp", Op::with("screen.workspace_cycle", "PREV")),
        MenuItem::Separator,
        MenuItem::op("Toggle Maximize Area", "Ctrl Space", Op::new("screen.screen_full_area")),
    ]
}

fn help_menu(_d: &Doc) -> Vec<MenuItem> {
    vec![MenuItem::Heading("Polyamour 0.1 on SexOS".into())]
}

fn topbar(ui: &mut Ui, doc: &Doc, workspaces: &[Workspace], active: &mut usize, r: Rect) {
    ui.p.fill(r, t::TOPBAR);
    ui.p.fill(Rect::new(r.x, r.bottom() - 1, r.w, 1), t::HAIRLINE);
    let (bar_y, bar_h) = (r.y + 4, r.h - 8);
    // The app menu: the SexOS lips and the program's name, where Blender has its logo.
    let name_w = ui.p.text_width("Polyamour");
    let app = Rect::new(r.x + 6, bar_y, 22 + 8 + name_w + 12, bar_h);
    let open_app_menu = ui.menu_title(app, "");
    let lips_w = 22u32;
    let lips_h = crate::brand::height_for(lips_w) as i32;
    let bg = if ui.hovered(app) { t::BUTTON_DARK_HOVER } else { t::TOPBAR };
    ui.p.lips(app.x + 6, app.y + (app.h - lips_h) / 2, lips_w, ui.p.ink(bg));
    ui.p.label(Rect::new(app.x + 6 + lips_w as i32 + 8, app.y, name_w + 4, app.h), "Polyamour", t::TEXT_HI, Align::Left);
    if open_app_menu {
        ui.open_menu(app, "Polyamour", help_menu(doc));
    }
    let menus: [(&str, fn(&Doc) -> Vec<MenuItem>); 5] = [("File", file_menu), ("Edit", edit_menu), ("Render", render_menu), ("Window", window_menu), ("Help", help_menu)];
    let mut x = app.right() + 4;
    for (title, items) in menus {
        let w = ui.p.text_width(title) + 16;
        let mr = Rect::new(x, bar_y, w, bar_h);
        if ui.menu_title(mr, title) {
            ui.open_menu(mr, "", items(doc));
        }
        x += w + 2;
    }
    // Scene and view layer selectors at the right.
    let vr = Rect::new(r.right() - 146, bar_y, 136, bar_h);
    ui.dropdown(vr, "ViewLayer");
    let sr = Rect::new(vr.x - 144, bar_y, 136, bar_h);
    ui.dropdown(sr, &doc.scene.name);
    // Workspace tabs: pills in a track between the menus and the selectors.
    // Tabs that don't fit go in a "More" menu, so nothing ever overlaps.
    let track = Rect::new(x + 14, bar_y, (sr.x - 14 - (x + 14)).max(0), bar_h);
    if track.w < 60 {
        return;
    }
    let widths: Vec<i32> = workspaces.iter().map(|w| ui.p.text_width(&w.name) + 22).collect();
    let more_w = 34;
    let total: i32 = widths.iter().sum::<i32>() + 4;
    let room = if total <= track.w { track.w } else { track.w - more_w - 4 };
    let mut shown = Vec::new();
    let mut used = 4;
    // The active tab is always shown; the others fill in order while they fit.
    for (i, &w) in widths.iter().enumerate() {
        let need = if i == *active || shown.contains(active) { w } else { w + widths[*active] };
        if used + need <= room {
            shown.push(i);
            used += w;
        }
    }
    if !shown.contains(active) {
        shown.push(*active);
        shown.sort_unstable();
    }
    let tw: i32 = shown.iter().map(|&i| widths[i]).sum::<i32>() + 4;
    let pill = Rect::new(track.x, track.y, tw.min(track.w), track.h);
    ui.p.round_rect(pill, pill.h / 2, t::BUTTON_DARK);
    ui.p.push_clip(pill);
    let mut tx = pill.x + 2;
    for &i in &shown {
        let tr = Rect::new(tx, pill.y + 2, widths[i], pill.h - 4);
        let on = i == *active;
        let hover = ui.hovered(tr);
        if on || hover {
            ui.p.round_rect(tr, tr.h / 2, if on { t::SELECTED } else { t::BUTTON_DARK_HOVER });
        }
        ui.p.label(tr, &workspaces[i].name, if on { t::TEXT_HI } else { t::TEXT_DIM }, Align::Center);
        if ui.clicked(tr) {
            *active = i;
        }
        tx += widths[i];
    }
    ui.p.pop_clip();
    if shown.len() < workspaces.len() {
        let mr = Rect::new(pill.right() + 4, bar_y, more_w, bar_h);
        if ui.menu_title(mr, "") {
            let items = (0..workspaces.len()).filter(|i| !shown.contains(i)).map(|i| MenuItem::op(&workspaces[i].name, "", Op::with("screen.workspace_set", &workspaces[i].name))).collect();
            ui.open_menu(mr, "Workspaces", items);
        }
        let (cx, cy) = mr.center();
        for k in -1..=1 {
            ui.p.circle((cx + k * 6) as f32, cy as f32, 1.6, t::TEXT_DIM);
        }
    }
}

fn statusbar(ui: &mut Ui, doc: &Doc, r: Rect) {
    ui.p.fill(r, t::STATUSBAR);
    ui.p.fill(Rect::new(r.x, r.y, r.w, 1), t::HAIRLINE);
    // Mouse hints as small key caps: what the left, middle and right buttons do.
    let mut hx = r.x + 10;
    for (cap, what) in [("L", "Select"), ("M", "Pan View"), ("R", "Context Menu")] {
        let cw = 16;
        let kr = Rect::new(hx, r.y + (r.h - 16) / 2, cw, 16);
        ui.p.round_rect(kr, 4, t::BUTTON);
        ui.p.label(kr, cap, t::TEXT_DIM, Align::Center);
        let ww = ui.p.text_width(what);
        ui.p.label(Rect::new(kr.right() + 6, r.y, ww + 2, r.h), what, t::TEXT_DIM, Align::Left);
        hx = kr.right() + 6 + ww + 18;
    }
    let s = &doc.scene;
    let mut stats = String::new();
    if let Some(a) = doc.active() {
        stats.push_str(&format!("Collection | {}", s.objects[a].name));
        if let ObjectData::Mesh(mi) = s.objects[a].data {
            let m = &s.meshes[mi];
            stats.push_str(&format!(" | Verts {} | Faces {}", m.vertex_count(), m.face_count()));
        }
        stats.push_str(" | ");
    }
    stats.push_str(&format!("Objects {}/{}", s.selected.len(), s.objects.len()));
    if !doc.report.is_empty() {
        stats = format!("{}    {}", doc.report, stats);
    }
    ui.p.label(Rect::new(r.x + r.w / 2, r.y, r.w / 2 - 10, r.h), &stats, t::TEXT_DIM, Align::Right);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(app: &mut App, x: i32, y: i32) {
        app.frame(Input::Move { x, y });
        app.frame(Input::Down { x, y, button: Button::Left, mods: Mods::NONE });
        app.frame(Input::Up { x, y, button: Button::Left });
    }

    #[test]
    fn shift_a_adds_a_mesh_and_ctrl_z_undoes() {
        let mut app = App::new(1280, 720);
        app.frame(Input::Tick);
        let n = app.doc.scene.objects.len();
        // Pointer over the viewport, Shift+A, then Mesh > UV Sphere.
        app.frame(Input::Move { x: 400, y: 300 });
        app.frame(Input::key_mods(Key::Char('a'), Mods::SHIFT));
        let pop = app.popup.clone().expect("add menu open");
        assert_eq!(pop.title, "Add");
        let r = pop.rect(&mut app.painter);
        // Hover "Mesh" (first item) to open the submenu, then click "UV Sphere" (4th).
        let (mx, my) = (r.x + 30, r.y + 2 + 24 + 11);
        app.frame(Input::Move { x: mx, y: my });
        let sub = app.popup.as_ref().unwrap().sub.as_ref().expect("submenu").1.rect(&mut app.painter);
        let (sx, sy) = (sub.x + 30, sub.y + 2 + 3 * 22 + 11);
        click(&mut app, sx, sy);
        assert_eq!(app.doc.scene.objects.len(), n + 1, "{}", app.doc.report);
        assert_eq!(app.doc.scene.objects[app.doc.active().unwrap()].name, "Sphere");
        app.frame(Input::key_mods(Key::Char('z'), Mods::CTRL));
        assert_eq!(app.doc.scene.objects.len(), n);
    }

    #[test]
    fn hovering_over_the_3d_view_draws_the_same_frame() {
        // The SexOS loop skips presenting a move whose frame is unchanged, so
        // moves over plain space must not repaint anything.
        let mut app = App::new(1280, 720);
        app.frame(Input::Tick);
        app.frame(Input::Move { x: 500, y: 360 });
        let a = app.painter.digest();
        let mut same = 0;
        for i in 1..=20 {
            app.frame(Input::Move { x: 500 + i * 3, y: 360 + i });
            same += (app.painter.digest() == a) as i32;
        }
        assert!(same >= 18, "only {same} of 20 moves left the frame as it was");
    }

    #[test]
    fn ctrl_s_on_a_new_file_asks_where_to_save() {
        let mut app = App::new(1280, 720);
        app.frame(Input::Tick);
        assert!(app.doc.path.is_none());
        app.frame(Input::key_mods(Key::Char('s'), Mods::CTRL));
        let b = app.browser.as_ref().expect("Save As browser open");
        assert!(matches!(b.purpose, Purpose::SaveAs));
    }

    #[test]
    fn workspace_tabs_switch() {
        let mut app = App::new(1600, 900);
        app.frame(Input::Tick);
        app.frame(Input::key_mods(Key::PageDown, Mods::CTRL));
        assert_eq!(app.workspaces[app.active_ws].name, "Modeling");
        app.frame(Input::key_mods(Key::PageUp, Mods::CTRL));
        assert_eq!(app.workspaces[app.active_ws].name, "Layout");
    }

    #[test]
    fn save_as_blend_writes_a_blend_file() {
        let mut app = App::new(1280, 720);
        app.frame(Input::Tick);
        let name = app.doc.scene.objects[0].name.clone();
        let mut a = crate::anim::Action::new("Move");
        a.curve_mut("location", 0).insert(1.0, 0.0, crate::anim::Interp::Linear);
        a.curve_mut("location", 0).insert(10.0, 3.0, crate::anim::Interp::Linear);
        app.doc.anim.actions.push(a);
        let o = app.doc.anim.entry(&name);
        app.doc.anim.objects[o].action = Some(app.doc.anim.actions.len() - 1);
        let path = std::env::temp_dir().join(format!("polyamour-save-{}.blend", std::process::id()));
        let path = path.to_string_lossy().to_string();
        app.doc.queue.push(Op::with("wm.save_as_mainfile", &path));
        app.frame(Input::Tick);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{e}: {}", app.doc.report));
        let _ = std::fs::remove_file(&path);
        assert_eq!(app.doc.path.as_deref(), Some(path.as_str()));
        let (scene, actions) = sex_3d::io::blend::import_blend_full(&bytes).unwrap();
        let names = |s: &sex_3d::Scene| s.objects.iter().map(|o| o.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&scene), names(&app.doc.scene));
        let act = actions.iter().find(|x| x.object == name).expect("action written");
        assert_eq!(act.action, "Move");
        assert_eq!(act.curves[0].keys.len(), 2);
        assert_eq!(act.curves[0].keys[1].interpolation, sex_3d::io::blend::INTERP_LINEAR);
        // Plain Save still writes Polyamour's own format, next to it.
        app.doc.queue.push(Op::new("wm.save_mainfile"));
        app.frame(Input::Tick);
        let poly = path.replace(".blend", ".poly");
        let text = std::fs::read(&poly).unwrap_or_else(|e| panic!("{e}: {}", app.doc.report));
        let _ = std::fs::remove_file(&poly);
        assert!(text.starts_with(b"polyops "));
    }

    #[test]
    fn f12_composites_through_use_nodes_and_fills_the_viewer() {
        let mut app = App::new(1280, 720);
        app.frame(Input::Tick);
        app.doc.settings.resolution_x = 32;
        app.doc.settings.resolution_y = 24;
        app.doc.settings.resolution_pct = 100;
        app.doc.settings.render_samples = 2;
        app.doc.settings.denoise = false;
        // Use Nodes creates Render Layers -> Composite.
        assert!(crate::nodetree::use_nodes(&mut app.doc, crate::nodetree::TreeRef::Compositor));
        let t = app.doc.scene.compositor.as_mut().unwrap();
        assert_eq!(t.links.len(), 1);
        let rl = t.find_type("CompositorNodeRLayers").unwrap();
        let co = t.find_type("CompositorNodeComposite").unwrap();
        // Render Layers -> Invert -> Composite, and a Viewer on the render.
        let inv = t.add("CompositorNodeInvert", [0.0, 0.0]).unwrap();
        let vw = t.add("CompositorNodeViewer", [0.0, -200.0]).unwrap();
        t.unlink_input(co, 0);
        t.link(rl, "Image", inv, "Color").unwrap();
        t.link(inv, "Color", co, "Image").unwrap();
        t.link(rl, "Image", vw, "Image").unwrap();
        app.doc.queue.push(Op::new("render.render"));
        app.frame(Input::Tick);
        assert!(app.doc.report.contains("composited"), "{}", app.doc.report);
        let comp = app.doc.render.clone().expect("render result");
        let view = app.doc.viewer.clone().expect("viewer node image");
        assert_eq!((comp.width, comp.height), (32, 24));
        assert_eq!((view.width, view.height), (32, 24));
        for (c, v) in comp.pixels.iter().zip(&view.pixels) {
            assert!((c[0] - (1.0 - v[0])).abs() < 1e-4, "{c:?} {v:?}");
        }
        // The Image Editor can switch to the Viewer Node.
        app.doc.queue.push(Op::with("image.browse", "Viewer Node"));
        app.frame(Input::Tick);
        assert!(app.doc.show_viewer);
    }
}
