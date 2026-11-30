// SPDX-License-Identifier: GPL-3.0-only
use sex_icons::*;

#[test]
fn every_icon_parses_and_draws_with_ink_at_small_and_large_sizes() {
    let mut count = 0;
    for side in [16usize, 24, 48, 96] {
        let (a, m) = scratch(side);
        let (mut acc, mut mask, mut px) = (vec![0; a], vec![0; m], vec![0u32; side * side]);
        for (kind, name, data) in all() {
            struct Nop;
            impl Sink for Nop {
                fn begin(&mut self, _: f32, _: f32, _: bool) {}
                fn line_to(&mut self, _: f32, _: f32) {}
                fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {}
                fn cubic_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
                fn close(&mut self) {}
                fn circle(&mut self, _: f32, _: f32, _: f32, _: bool) {}
            }
            assert!(data.starts_with("@maya ") || walk(data, &mut Nop), "{name} does not parse");
            assert!(draw(kind, name, side, &Palette::BRAND, &mut acc, &mut mask, &mut px), "{name}");
            let ink = px.iter().filter(|p| **p >> 24 > 128).count();
            assert!(ink * 100 >= side * side, "{name} at {side}px has almost no ink");
            count += 1;
        }
    }
    assert!(count >= 4 * 100);
}

#[test]
fn every_app_and_file_icon_has_its_svg_and_png() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icons");
    for (kind, name, _) in all() {
        let dir = match kind { Kind::Line => "line", Kind::App => "app", Kind::File => "file" };
        assert!(root.join(format!("svg/{dir}/{name}.svg")).exists(), "run scripts/brand/icons.py: {name}");
        if kind != Kind::Line {
            for px in [16, 24, 32, 48, 64, 128, 256] {
                assert!(root.join(format!("png/{px}/{name}.png")).exists(), "run scripts/brand/icons.py: {name} {px}");
            }
        }
    }
}

#[test]
fn programs_and_files_find_their_icons() {
    assert_eq!(app_for("files"), Some("loom"));
    assert_eq!(app_for("spindle"), Some("spindle"));
    assert_eq!(app_for("term"), Some("spindle"));
    assert_eq!(app_for("patchwork"), app_for("sexshop"));
    assert_eq!(app_for("dreamroot"), app_for("date"));
    assert_eq!(app_for("nonesuch"), None);
    assert_eq!(file_for(b"Holiday.JPG", false), "image");
    assert_eq!(file_for(b"notes", false), "file");
    assert_eq!(file_for(b"music", true), "folder");
    for n in ["folder", "text", "pdf", "image", "raw", "video", "audio", "archive", "file"] {
        assert!(find(Kind::File, n).is_some(), "{n}");
    }
    for n in ["wifi", "wifi-off", "volume", "volume-off", "battery", "bell", "bluetooth", "power"] {
        assert!(find(Kind::Line, n).is_some(), "{n}");
    }
}

#[test]
fn bad_data_is_refused() {
    let (a, m) = scratch(24);
    let (mut acc, mut mask) = (vec![0; a], vec![0; m]);
    assert!(!coverage("M1 2 3", Place::square(24), 2.0, 24, 24, &mut acc, &mut mask));
    assert!(!coverage("X1 2", Place::square(24), 2.0, 24, 24, &mut acc, &mut mask));
    assert!(coverage("M2 2 L22 22", Place::square(24), 2.0, 24, 24, &mut acc, &mut mask));
}

#[test]
fn every_app_icon_has_its_own_tinted_tile() {
    let side = 48;
    let (a, m) = scratch(side);
    let (mut acc, mut mask, mut px) = (vec![0; a], vec![0; m], vec![0u32; side * side]);
    let mut seen = std::collections::BTreeSet::new();
    for (kind, name, _) in all() {
        if kind != Kind::App { continue; }
        let tint = sex_icons::app_tint(name).unwrap_or_else(|| panic!("{name} needs a tint line in icons.txt"));
        let pal = Palette::app_in(name, Style::Tile);
        assert_ne!(pal, Palette::BRAND, "{name}");
        assert!(seen.insert(tint), "{name} shares its colour");
        assert!(draw(kind, name, side, &pal, &mut acc, &mut mask, &mut px));
        // The tile's middle-left edge is the app's colour (within the top-lit gradient).
        let p = px[(side / 2) * side + 3] & 0xff_ffff;
        let near = |a: u32, b: u32| (0..3).all(|s| ((a >> (s * 8)) & 0xff).abs_diff((b >> (s * 8)) & 0xff) <= 48);
        assert!(near(p, tint), "{name}: tile {p:06x} vs tint {tint:06x}");
    }
    // Aliases find the same colours; programs without a tint keep the brand badge.
    assert_eq!(Palette::app_in("files", Style::Tile), Palette::app_in("loom", Style::Tile));
    assert_eq!(Palette::app_in("nonesuch", Style::Charcoal), Palette::BRAND);
    assert_eq!(Palette::for_icon(Kind::File, "loom"), Palette::BRAND);
}

#[test]
fn app_icons_follow_the_theme_and_draw_their_artwork() {
    let side = 48;
    let (a, m) = scratch(side);
    let (mut acc, mut mask, mut px) = (vec![0; a], vec![0; m], vec![0u32; side * side]);
    let mut with_art = 0;
    for (kind, name, _) in all() {
        if kind != Kind::App { continue; }
        for style in [Style::Tile, Style::Charcoal] {
            let pal = Palette::app_in(name, style);
            assert!(draw(kind, name, side, &pal, &mut acc, &mut mask, &mut px), "{name} {style:?}");
            // The artwork shows: some pixels are its light tone or ivory paper, not just the tile.
            let near = |p: u32, c: u32| (0..3).all(|s| ((p >> (s * 8)) & 0xff).abs_diff((c >> (s * 8)) & 0xff) <= 24);
            assert!(px.iter().filter(|p| near(**p & 0xff_ffff, pal.art[0]) || near(**p & 0xff_ffff, GLYPH_IVORY)).count() >= 6, "{name} {style:?} shows no artwork");
        }
        if has_art(name) {
            with_art += 1;
            for (t, w, d) in art(name) {
                assert!(matches!(t, "light" | "shade" | "deep" | "cut" | "ink" | "paper") || t.len() == 6 || t.len() == 8, "{name}: tone {t}");
                assert!(w >= 0.0 && !d.is_empty());
            }
        }
    }
    assert!(with_art >= 20, "{with_art} apps drawn from artwork");
    // Dark theme: charcoal tiles.
    let dark = Palette::app_in("loom", Style::Charcoal);
    assert_eq!((dark.badge_top, dark.badge_bottom), (CHARCOAL_TOP, CHARCOAL_BOTTOM));
    set_dark(true);
    assert_eq!(style(), Style::Charcoal);
    assert_eq!(Palette::app("loom"), dark);
    set_dark(false);
    assert_eq!(Palette::app("loom"), Palette::app_in("loom", Style::Tile));
}
