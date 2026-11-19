// SPDX-License-Identifier: GPL-3.0-only
//! Shared font picker state machine and self-contained software UI renderer.
//!
//! Provides a complete, toolkit-agnostic font selection widget shared by SexOS apps
//! (Weft, egui, Quil, Jot, or raw windows). Handles keyboard and mouse navigation,
//! search filtering, font family selection, size presets, live multilingual specimen
//! preview (`AaBbCc 0123 · 天地玄黄 · السلام عليكم · שלום עולם · 🚀✨`), and blits
//! directly into any 32-bit `0xAARRGGBB` pixel buffer.

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use crate::catalog::{FontCatalog, FontEntry, FontFilter};
use crate::layout::{layout_paragraph, LayoutOptions};
use crate::shaper::Shaper;

pub const PRESET_SIZES: [f32; 11] = [9.0, 10.0, 11.0, 12.0, 14.0, 16.0, 18.0, 24.0, 32.0, 48.0, 72.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Backspace,
    Char(char),
    Enter,
    Escape,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FontSelection {
    pub family: String,
    pub subfamily: String,
    pub weight: u16,
    pub size: f32,
    pub font_data: &'static [u8],
}

pub struct FontPicker {
    catalog: FontCatalog,
    filter_query: String,
    selected_index: usize,
    selected_size: f32,
    scroll_offset: usize,
    specimen: String,
    is_confirmed: bool,
    is_cancelled: bool,
    monospace_only: bool,
}

impl Default for FontPicker {
    fn default() -> Self {
        Self::new()
    }
}

impl FontPicker {
    pub fn new() -> Self {
        Self {
            catalog: FontCatalog::new(),
            filter_query: String::new(),
            selected_index: 0,
            selected_size: 16.0,
            scroll_offset: 0,
            specimen: String::from("AaBbCc 0123 · 天地玄黄 · السلام عليكم · שלום עולם · 🚀✨"),
            is_confirmed: false,
            is_cancelled: false,
            monospace_only: false,
        }
    }

    pub fn set_monospace_only(&mut self, mono: bool) {
        self.monospace_only = mono;
        self.selected_index = 0;
        self.scroll_offset = 0;
    }

    pub fn set_selected_size(&mut self, size: f32) {
        self.selected_size = size.clamp(6.0, 120.0);
    }

    pub fn selected_size(&self) -> f32 {
        self.selected_size
    }

    pub fn set_specimen(&mut self, text: &str) {
        self.specimen = String::from(text);
    }

    pub fn is_confirmed(&self) -> bool {
        self.is_confirmed
    }

    pub fn is_cancelled(&self) -> bool {
        self.is_cancelled
    }

    pub fn reset_actions(&mut self) {
        self.is_confirmed = false;
        self.is_cancelled = false;
    }

    pub fn filtered_entries(&self) -> Vec<&FontEntry> {
        let filter = FontFilter {
            query: if self.filter_query.is_empty() {
                None
            } else {
                Some(self.filter_query.clone())
            },
            monospace_only: self.monospace_only,
            ..Default::default()
        };
        self.catalog.query(&filter)
    }

    pub fn selected_entry(&self) -> Option<&FontEntry> {
        let entries = self.filtered_entries();
        entries.get(self.selected_index).copied()
    }

    pub fn selection(&self) -> Option<FontSelection> {
        let entry = self.selected_entry()?;
        Some(FontSelection {
            family: entry.family.clone(),
            subfamily: entry.subfamily.clone(),
            weight: entry.weight,
            size: self.selected_size,
            font_data: entry.data,
        })
    }

    pub fn handle_key(&mut self, key: PickerKey) -> bool {
        let entries_count = self.filtered_entries().len();

        match key {
            PickerKey::Up => {
                if self.selected_index > 0 {
                    self.selected_index -= 1;
                    if self.selected_index < self.scroll_offset {
                        self.scroll_offset = self.selected_index;
                    }
                    return true;
                }
            }
            PickerKey::Down => {
                if entries_count > 0 && self.selected_index + 1 < entries_count {
                    self.selected_index += 1;
                    if self.selected_index >= self.scroll_offset + 8 {
                        self.scroll_offset = self.selected_index - 7;
                    }
                    return true;
                }
            }
            PickerKey::PageUp => {
                self.selected_index = self.selected_index.saturating_sub(6);
                self.scroll_offset = self.scroll_offset.saturating_sub(6);
                return true;
            }
            PickerKey::PageDown => {
                if entries_count > 0 {
                    self.selected_index = (self.selected_index + 6).min(entries_count - 1);
                    if self.selected_index >= self.scroll_offset + 8 {
                        self.scroll_offset = self.selected_index - 7;
                    }
                    return true;
                }
            }
            PickerKey::Home => {
                self.selected_index = 0;
                self.scroll_offset = 0;
                return true;
            }
            PickerKey::End => {
                if entries_count > 0 {
                    self.selected_index = entries_count - 1;
                    self.scroll_offset = self.selected_index.saturating_sub(7);
                    return true;
                }
            }
            PickerKey::Backspace => {
                if !self.filter_query.is_empty() {
                    self.filter_query.pop();
                    self.selected_index = 0;
                    self.scroll_offset = 0;
                    return true;
                }
            }
            PickerKey::Char(c) => {
                if !c.is_control() {
                    self.filter_query.push(c);
                    self.selected_index = 0;
                    self.scroll_offset = 0;
                    return true;
                }
            }
            PickerKey::Enter => {
                self.is_confirmed = true;
                return true;
            }
            PickerKey::Escape => {
                self.is_cancelled = true;
                return true;
            }
        }

        false
    }

    /// Handles a pointer press at `(x, y)` in a picker window of `width` x `height`
    /// pixels: the same geometry [`Self::render`] drew, so the click lands on what
    /// the user sees at any window size.
    pub fn handle_click(&mut self, x: i32, y: i32, width: usize, height: usize) -> bool {
        if x < 0 || y < 0 {
            return false;
        }
        let g = PickerGeometry::new(width, height);

        // 1. Check family list click (8 rows of `row_h` px each)
        if in_rect(x, y, g.list_x, g.list_y, g.list_w, g.list_h) {
            let row = ((y - g.list_y as i32) / g.row_h as i32) as usize;
            let target_idx = self.scroll_offset + row;
            let entries_count = self.filtered_entries().len();
            if target_idx < entries_count {
                self.selected_index = target_idx;
                return true;
            }
        }

        // 2. Check size preset click (two columns of rows)
        if in_rect(x, y, g.size_x, g.size_y, g.size_w, g.size_h) {
            let col = if x < (g.size_x + g.size_w / 2) as i32 { 0 } else { 1 };
            let row = ((y - g.size_y as i32) / g.preset_row_h as i32) as usize;
            let preset_idx = row * 2 + col;
            if preset_idx < PRESET_SIZES.len() {
                self.selected_size = PRESET_SIZES[preset_idx];
                return true;
            }
        }

        // 3. Check OK button click
        if in_rect(x, y, g.ok_x, g.btn_y, g.btn_w, g.btn_h) {
            self.is_confirmed = true;
            return true;
        }

        // 4. Check Cancel button click
        if in_rect(x, y, g.cancel_x, g.btn_y, g.btn_w, g.btn_h) {
            self.is_cancelled = true;
            return true;
        }

        false
    }

    pub fn handle_scroll(&mut self, delta: i32) -> bool {
        let entries_count = self.filtered_entries().len();
        if entries_count <= 8 {
            return false;
        }

        if delta > 0 && self.scroll_offset > 0 {
            self.scroll_offset -= 1;
            return true;
        } else if delta < 0 && self.scroll_offset + 8 < entries_count {
            self.scroll_offset += 1;
            return true;
        }

        false
    }

    /// Renders the complete font picker dialog into a 32-bit pixel buffer `target`.
    pub fn render(&self, target: &mut [u32], width: usize, height: usize) {
        let Some(need) = width.checked_mul(height) else { return; };
        if width < 100 || height < 100 || target.len() < need {
            return;
        }

        let g = PickerGeometry::new(width, height);

        // Theme colors
        let bg_color = 0xFF181A20;
        let card_color = 0xFF222630;
        let border_color = 0xFF353C4D;
        let select_color = 0xFF2F4F7F;
        let text_color = 0xFFEDEDED;
        let text_dim = 0xFF9E9E9E;
        let ok_btn_color = 0xFF2563EB;
        let cancel_btn_color = 0xFF374151;

        // Clear background
        target.fill(bg_color);

        // Search bar
        fill_rect(target, width, height, 16, 16, width.saturating_sub(32), 32, card_color);
        stroke_rect(target, width, height, 16, 16, width.saturating_sub(32), 32, border_color);

        // Family list pane
        fill_rect(target, width, height, g.list_x, g.list_y, g.list_w, g.list_h, card_color);
        stroke_rect(target, width, height, g.list_x, g.list_y, g.list_w, g.list_h, border_color);

        // Size presets pane
        fill_rect(target, width, height, g.size_x, g.size_y, g.size_w, g.size_h, card_color);
        stroke_rect(target, width, height, g.size_x, g.size_y, g.size_w, g.size_h, border_color);

        // Specimen box
        fill_rect(target, width, height, 16, g.spec_y, width.saturating_sub(32), g.spec_h, 0xFF12141A);
        stroke_rect(target, width, height, 16, g.spec_y, width.saturating_sub(32), g.spec_h, border_color);

        // OK & Cancel buttons
        fill_rect(target, width, height, g.cancel_x, g.btn_y, g.btn_w, g.btn_h, cancel_btn_color);
        fill_rect(target, width, height, g.ok_x, g.btn_y, g.btn_w, g.btn_h, ok_btn_color);

        // Draw font rows
        let entries = self.filtered_entries();
        let visible_count = 8.min(entries.len().saturating_sub(self.scroll_offset));

        let ui_shaper = Shaper::default();

        for i in 0..visible_count {
            let entry_idx = self.scroll_offset + i;
            let entry = entries[entry_idx];
            let row_y = g.list_y + 2 + i * g.row_h;
            let is_selected = entry_idx == self.selected_index;

            if is_selected {
                fill_rect(
                    target,
                    width,
                    height,
                    g.list_x + 2,
                    row_y,
                    g.list_w.saturating_sub(4),
                    18,
                    select_color,
                );
            }

            // Draw entry name
            let entry_layout = layout_paragraph(
                &ui_shaper,
                &entry.name,
                &LayoutOptions {
                    font_size: 13.0,
                    ..Default::default()
                },
            );
            entry_layout.draw(
                &ui_shaper,
                target,
                width,
                width,
                height,
                24,
                row_y as i32 + 2,
                if is_selected { 0xFFFFFFFF } else { text_color },
            );
        }

        // Draw active search text or placeholder
        let search_text = if self.filter_query.is_empty() {
            "Search fonts... (type to filter)"
        } else {
            &self.filter_query
        };
        let search_layout = layout_paragraph(
            &ui_shaper,
            search_text,
            &LayoutOptions {
                font_size: 14.0,
                ..Default::default()
            },
        );
        search_layout.draw(
            &ui_shaper,
            target,
            width,
            width,
            height,
            24,
            24,
            if self.filter_query.is_empty() { text_dim } else { text_color },
        );

        // Draw live specimen using chosen font
        if let Some(entry) = self.selected_entry() {
            let specimen_shaper = Shaper::new(entry.data);
            let specimen_layout = layout_paragraph(
                &specimen_shaper,
                &self.specimen,
                &LayoutOptions {
                    font_size: self.selected_size,
                    max_width: Some(width.saturating_sub(48) as f32),
                    ..Default::default()
                },
            );
            specimen_layout.draw(
                &specimen_shaper,
                target,
                width,
                width,
                height,
                24,
                g.spec_y as i32 + 8,
                text_color,
            );
        }

        // Button labels
        let cancel_layout = layout_paragraph(&ui_shaper, "Cancel", &LayoutOptions { font_size: 13.0, ..Default::default() });
        cancel_layout.draw(&ui_shaper, target, width, width, height, g.cancel_x as i32 + 18, g.btn_y as i32 + 6, text_color);

        let ok_layout = layout_paragraph(&ui_shaper, "OK", &LayoutOptions { font_size: 13.0, ..Default::default() });
        ok_layout.draw(&ui_shaper, target, width, width, height, g.ok_x as i32 + 28, g.btn_y as i32 + 6, 0xFFFFFFFF);
    }
}

/// The picker's panel layout at a window size, one definition for [`FontPicker::render`]
/// and [`FontPicker::handle_click`], so hit-testing matches what is drawn at any size.
struct PickerGeometry {
    list_x: usize,
    list_y: usize,
    list_w: usize,
    list_h: usize,
    row_h: usize,
    size_x: usize,
    size_y: usize,
    size_w: usize,
    size_h: usize,
    preset_row_h: usize,
    spec_y: usize,
    spec_h: usize,
    cancel_x: usize,
    ok_x: usize,
    btn_y: usize,
    btn_w: usize,
    btn_h: usize,
}

impl PickerGeometry {
    fn new(width: usize, height: usize) -> Self {
        let list_w = (width * 6 / 10).saturating_sub(20);
        let size_x = 16 + list_w + 12;
        let size_w = width.saturating_sub(size_x + 16);
        let spec_y = 230;
        let spec_h = height.saturating_sub(spec_y + 48);
        let btn_y = height.saturating_sub(40);
        let ok_x = width.saturating_sub(96);
        let cancel_x = width.saturating_sub(184);
        Self {
            list_x: 16,
            list_y: 60,
            list_w,
            list_h: 160,
            row_h: 20,
            size_x,
            size_y: 60,
            size_w,
            size_h: 160,
            preset_row_h: 26,
            spec_y,
            spec_h,
            cancel_x,
            ok_x,
            btn_y,
            btn_w: 80,
            btn_h: 30,
        }
    }
}

/// Whether `(x, y)` falls inside the rectangle at `(rx, ry)` of `rw` x `rh` pixels.
fn in_rect(x: i32, y: i32, rx: usize, ry: usize, rw: usize, rh: usize) -> bool {
    let x = x as usize;
    let y = y as usize;
    let x1 = rx.saturating_add(rw);
    let y1 = ry.saturating_add(rh);
    x >= rx && x < x1 && y >= ry && y < y1
}

fn fill_rect(target: &mut [u32], stride: usize, height: usize, x: usize, y: usize, w: usize, h: usize, color: u32) {
    if w == 0 || h == 0 || stride == 0 || height == 0 {
        return;
    }
    let x1 = x.saturating_add(w).min(stride);
    let y1 = y.saturating_add(h).min(height);
    for row in y..y1 {
        let Some(r_start) = row.checked_mul(stride) else { continue; };
        for col in x..x1 {
            if let Some(d_idx) = r_start.checked_add(col) {
                if let Some(px) = target.get_mut(d_idx) {
                    *px = color;
                }
            }
        }
    }
}

fn stroke_rect(target: &mut [u32], stride: usize, height: usize, x: usize, y: usize, w: usize, h: usize, color: u32) {
    if w == 0 || h == 0 || stride == 0 || height == 0 {
        return;
    }
    let x1 = x.saturating_add(w).saturating_sub(1).min(stride.saturating_sub(1));
    let y1 = y.saturating_add(h).saturating_sub(1).min(height.saturating_sub(1));
    if x > x1 || y > y1 {
        return;
    }

    for col in x..=x1 {
        if let Some(idx) = y.checked_mul(stride).and_then(|r| r.checked_add(col)) {
            if let Some(px) = target.get_mut(idx) {
                *px = color;
            }
        }
        if let Some(idx) = y1.checked_mul(stride).and_then(|r| r.checked_add(col)) {
            if let Some(px) = target.get_mut(idx) {
                *px = color;
            }
        }
    }
    for row in y..=y1 {
        if let Some(idx) = row.checked_mul(stride).and_then(|r| r.checked_add(x)) {
            if let Some(px) = target.get_mut(idx) {
                *px = color;
            }
        }
        if let Some(idx) = row.checked_mul(stride).and_then(|r| r.checked_add(x1)) {
            if let Some(px) = target.get_mut(idx) {
                *px = color;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn test_picker_navigation_and_selection() {
        let mut picker = FontPicker::new();
        assert!(!picker.filtered_entries().is_empty());
        let initial_fam = picker.selected_entry().unwrap().name.clone();

        picker.handle_key(PickerKey::Down);
        let next_fam = picker.selected_entry().unwrap().name.clone();
        assert_ne!(initial_fam, next_fam);

        picker.handle_key(PickerKey::Enter);
        assert!(picker.is_confirmed());
    }

    #[test]
    fn test_picker_render() {
        let picker = FontPicker::new();
        let mut target = vec![0u32; 480 * 360];
        picker.render(&mut target, 480, 360);
        let non_zero = target.iter().filter(|&&px| px != 0).count();
        assert!(non_zero > 1000, "Picker rendered pixels must be populated");
    }

    #[test]
    fn test_picker_clicks_match_rendered_geometry_at_any_size() {
        // The click handler and render share one geometry, so this must hold at
        // the classic size and at larger windows alike.
        for (w, h) in [(480usize, 360usize), (640usize, 480usize), (1024usize, 768usize)] {
            let mut picker = FontPicker::new();
            let n = picker.filtered_entries().len();
            assert!(n >= 8, "the catalog holds enough faces to test 8 rows");

            // Family list: first row and fourth row.
            assert!(picker.handle_click(24, 70, w, h), "click on row 0");
            assert_eq!(picker.selected_index, 0);
            assert!(picker.handle_click(24, 60 + 3 * 20 + 5, w, h), "click on row 3");
            assert_eq!(picker.selected_index, 3);

            // Size preset pane: its top-left cell is the 9.0 preset.
            let list_w = (w * 6 / 10).saturating_sub(20);
            let size_x = 16 + list_w + 12;
            let size_w = w.saturating_sub(size_x + 16);
            assert!(picker.handle_click(size_x as i32 + 4, 70, w, h), "click on size preset 9.0");
            assert_eq!(picker.selected_size(), PRESET_SIZES[0]);
            // Its second column, third row is the 14.0 preset (row 2, col 1).
            assert!(picker.handle_click(
                (size_x + size_w / 2 + 6) as i32,
                60 + 2 * 26 + 5,
                w,
                h,
            ));
            assert_eq!(picker.selected_size(), PRESET_SIZES[5]);

            // OK and Cancel buttons at the bottom right.
            assert!(!picker.is_confirmed());
            assert!(picker.handle_click((w - 50) as i32, (h - 20) as i32, w, h), "click OK");
            assert!(picker.is_confirmed());
            picker.reset_actions();
            assert!(picker.handle_click((w - 130) as i32, (h - 20) as i32, w, h), "click Cancel");
            assert!(picker.is_cancelled());

            // The search bar and dead space are not clickable.
            picker.reset_actions();
            assert!(!picker.handle_click((w / 2) as i32, 30, w, h), "search bar is not a button");
            assert!(!picker.handle_click(4, 4, w, h), "window edge is dead space");
            assert!(!picker.is_confirmed());
            assert!(!picker.is_cancelled());
        }
    }
}
