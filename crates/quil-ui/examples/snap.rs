// SPDX-License-Identifier: GPL-3.0-only
//! Paints Quil's window over memory files and writes PPM snapshots:
//! `cargo run -p quil-ui --example snap -- OUT_DIR [WIDTH HEIGHT]`.

use quil_core::keymap::{Named, K};
use quil_ui::mem::MemHost;
use quil_ui::{App, KeyIn, PtrIn, PtrKind};
use std::io::Write;

const DEMO: &str = r#"// SPDX-License-Identifier: GPL-3.0-only
//! Quil demo: a tiny piece of Rust to show off the colours.

use core::fmt;

/// A point on the plane.
#[derive(Clone, Copy, Debug)]
pub struct Point { pub x: i32, pub y: i32 }

impl Point {
    pub const ORIGIN: Point = Point { x: 0, y: 0 };

    /// Manhattan distance to another point.
    pub fn distance(self, other: Point) -> u32 {
        (self.x - other.x).unsigned_abs() + (self.y - other.y).unsigned_abs()
    }
}

impl fmt::Display for Point {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "({}, {})", self.x, self.y)
    }
}

fn main() {
    let a = Point { x: 3, y: 4 };
    let b = Point::ORIGIN;
    println!("{} is {} steps from {}", a, a.distance(b), b);
}
"#;

fn save(app: &mut App, w: usize, h: usize, path: &std::path::Path) {
    let mut px = vec![0u32; w * h];
    app.draw(&mut px, w, h);
    let mut f = std::fs::File::create(path).unwrap();
    write!(f, "P6\n{w} {h}\n255\n").unwrap();
    let mut bytes = Vec::with_capacity(w * h * 3);
    for p in px { bytes.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]); }
    f.write_all(&bytes).unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = std::path::PathBuf::from(args.get(1).cloned().unwrap_or_else(|| String::from(".")));
    let w: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1280);
    let h: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(800);
    std::fs::create_dir_all(&out).unwrap();

    let mut host = MemHost::with(&[
        ("demo/src/main.rs", DEMO),
        ("demo/src/point.rs", "pub mod point;\n"),
        ("demo/README.md", "# Demo\n\nA small project.\n"),
        ("demo/Cargo.toml", "[package]\nname = \"demo\"\n"),
        ("demo/notes/todo.txt", "graft Quil on the x17\n"),
    ]);
    let mut app = App::new();
    app.layout(w, h);
    save(&mut app, w, h, &out.join("quil-welcome.ppm"));

    app.set_root(b"demo", &mut host);
    // Expand src and open main.rs from the tree.
    let mut px = vec![0u32; w * h];
    app.draw(&mut px, w, h);
    if let Some(i) = app.tree.rows.iter().position(|r| r.name == b"src") { app.tree.selected = i; app.tree.activate(&mut quil_ui::HostFs(&mut host)); }
    app.open(b"demo/src/main.rs", &mut host);
    app.open(b"demo/README.md", &mut host);
    app.open(b"demo/src/main.rs", &mut host);
    app.focus = quil_ui::Focus::Editor;
    // Put the cursor on `distance` and select a word, then type a little to mark it modified.
    for _ in 0..13 { app.key(KeyIn::named(Named::Down), &mut host); }
    for _ in 0..11 { app.key(KeyIn::named(Named::Right), &mut host); }
    app.key(KeyIn { k: K::Named(Named::Right), ctrl: true, shift: true, alt: false, sup: false }, &mut host);
    app.draw(&mut px, w, h);
    let hover = app.lay.tools[2].0;
    app.pointer(PtrIn::at(hover.x + 5, hover.y + 5, PtrKind::Move), &mut host);
    save(&mut app, w, h, &out.join("quil-editor.ppm"));

    // Find bar with matches.
    app.key(KeyIn::ctrl('f'), &mut host);
    save(&mut app, w, h, &out.join("quil-find.ppm"));
    app.key(KeyIn::ctrl('r'), &mut host);
    for c in "Point".chars() { let _ = c; }
    app.key(KeyIn::named(Named::Tab), &mut host);
    for c in "Spot".chars() { app.key(KeyIn::ch(c), &mut host); }
    save(&mut app, w, h, &out.join("quil-replace.ppm"));
    app.key(KeyIn::named(Named::Esc), &mut host);

    // Right-click menu.
    app.draw(&mut px, w, h);
    let t = app.lay.text;
    app.pointer(PtrIn::at(t.x + 200, t.y + 120, PtrKind::Down(2)), &mut host);
    app.pointer(PtrIn::at(t.x + 230, t.y + 190, PtrKind::Move), &mut host);
    save(&mut app, w, h, &out.join("quil-context.ppm"));
    app.key(KeyIn::named(Named::Esc), &mut host);

    // The ☰ menu.
    app.draw(&mut px, w, h);
    let m = app.lay.tools.iter().find(|x| x.1 == quil_ui::Tool::Menu).unwrap().0;
    app.pointer(PtrIn::at(m.x + 4, m.y + 4, PtrKind::Down(0)), &mut host);
    app.pointer(PtrIn::at(m.x + 4, m.y + 4, PtrKind::Up(0)), &mut host);
    let at = app.menu.as_ref().unwrap().at;
    app.pointer(PtrIn::at(at.x + 40, at.y + 6 + 28 * 3 + 10, PtrKind::Move), &mut host);
    save(&mut app, w, h, &out.join("quil-menu.ppm"));
    app.key(KeyIn::named(Named::Esc), &mut host);

    // Go to file.
    app.key(KeyIn::ctrl('p'), &mut host);
    for c in "rs".chars() { app.key(KeyIn::ch(c), &mut host); }
    save(&mut app, w, h, &out.join("quil-goto-file.ppm"));
    app.key(KeyIn::named(Named::Esc), &mut host);

    // Command palette.
    app.key(KeyIn { k: K::Char('i'), ctrl: true, shift: false, alt: true, sup: false }, &mut host);
    for c in "zoom".chars() { app.key(KeyIn::ch(c), &mut host); }
    save(&mut app, w, h, &out.join("quil-palette.ppm"));
    app.key(KeyIn::named(Named::Esc), &mut host);

    // Save changes? dialog.
    app.key(KeyIn::ch('x'), &mut host);
    app.key(KeyIn::ctrl('w'), &mut host);
    save(&mut app, w, h, &out.join("quil-close-dialog.ppm"));
    app.key(KeyIn::named(Named::Esc), &mut host);
    eprintln!("snapshots in {}", out.display());
}
