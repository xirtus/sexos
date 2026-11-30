// SPDX-License-Identifier: GPL-3.0-only
//! Pixel geometry shared by the video transport and its pointer targets.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Toggle,
    Seek(u32),
    Mute,
    Volume(u32),
    Captions,
    Audio,
    Fullscreen,
}

#[derive(Clone, Copy, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            x,
            y,
            w: w.max(0),
            h: h.max(0),
        }
    }
    pub fn hit(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn cx(self) -> i32 {
        self.x + self.w / 2
    }
    pub fn cy(self) -> i32 {
        self.y + self.h / 2
    }
    pub fn value(self, x: i32, max: u32) -> u32 {
        let span = (self.w - 1).max(1);
        ((x - self.x).clamp(0, span) as u32 * max + span as u32 / 2) / span as u32
    }
}
pub fn band(h: usize) -> usize {
    (h / 5).clamp(54, 94).min(h)
}

pub struct Layout {
    pub top: i32,
    pub seek: Rect,
    pub play: Rect,
    pub mute: Rect,
    pub volume: Rect,
    pub time: Rect,
    pub cc: Rect,
    pub audio: Rect,
    pub fullscreen: Rect,
    pub menu: Rect,
    pub menu_row: i32,
}
impl Layout {
    pub fn new(width: usize, height: usize) -> Self {
        let (w, h) = (width as i32, height as i32);
        let pad = (w / 40).clamp(4, 30);
        let bw = ((w - 2 * pad) / 6).clamp(0, if w < 380 { 31 } else { 42 });
        let bottom = (h - (h / 65).clamp(2, 10)).max(0);
        let top = h - band(height) as i32;
        let row_h = (bottom - top - 20).clamp(0, 40);
        let ry = bottom - row_h;
        let row = |x, width| Rect::new(x, ry, width, row_h);
        let play = row(pad, bw);
        let fullscreen = row(w - pad - bw, bw);
        let audio = row(fullscreen.x - bw, bw);
        let cc = row(audio.x - bw, bw);
        let mute = row(play.x + bw, bw);
        let volume = row(
            mute.x + bw,
            if w >= 310 { (w / 7).clamp(38, 90) } else { 0 },
        );
        let time_x = volume.x + volume.w + if w >= 310 { 14 } else { 1 };
        let time = row(time_x, cc.x - time_x - 2);
        let seek = Rect::new(pad + 4, ry - 18, w - 2 * (pad + 4), 18);
        let menu_row = if h < 200 { 20 } else { 30 };
        let menu = Rect::new(
            (w - pad - 244).max(pad),
            0,
            (w - 2 * pad).clamp(0, 244),
            top,
        );
        Self {
            top,
            seek,
            play,
            mute,
            volume,
            time,
            cc,
            audio,
            fullscreen,
            menu,
            menu_row,
        }
    }
    pub fn hit(&self, x: i16, y: i16) -> Option<Control> {
        let (x, y) = (i32::from(x), i32::from(y));
        if self.seek.hit(x, y) {
            Some(Control::Seek(self.seek.value(x, 1000)))
        } else if self.play.hit(x, y) {
            Some(Control::Toggle)
        } else if self.mute.hit(x, y) {
            Some(Control::Mute)
        } else if self.volume.hit(x, y) {
            Some(Control::Volume(self.volume.value(x, 100)))
        } else if self.cc.hit(x, y) {
            Some(Control::Captions)
        } else if self.audio.hit(x, y) {
            Some(Control::Audio)
        } else if self.fullscreen.hit(x, y) {
            Some(Control::Fullscreen)
        } else {
            None
        }
    }
    pub fn drag(&self, x: i16, control: Control) -> Control {
        match control {
            Control::Seek(_) => Control::Seek(self.seek.value(i32::from(x), 1000)),
            Control::Volume(_) => Control::Volume(self.volume.value(i32::from(x), 100)),
            other => other,
        }
    }
    pub fn menu_rows(&self, count: usize, focus: usize) -> (Rect, usize, usize) {
        // Keep at least one choice visible even in a short player.
        let bottom = self.menu.h.max(self.menu_row * 2 + 8);
        let visible = ((bottom - 8) / self.menu_row - 1).clamp(1, 5) as usize;
        let n = count.min(visible);
        let first = focus.saturating_sub(n / 2).min(count.saturating_sub(n));
        let height = 8 + (n as i32 + 1) * self.menu_row;
        (
            Rect::new(self.menu.x, bottom - height, self.menu.w, height),
            first,
            n,
        )
    }
    pub fn menu_hit(&self, x: i16, y: i16, count: usize, focus: usize) -> Option<usize> {
        let (panel, first, n) = self.menu_rows(count, focus);
        let from_top = i32::from(y) - (panel.y + 4 + self.menu_row);
        if !panel.hit(i32::from(x), i32::from(y)) || from_top < 0 {
            return None;
        }
        let index = (from_top / self.menu_row) as usize;
        (index < n).then_some(first + index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn buttons_match_layout_and_sliders_clamp() {
        for (w, h) in [(100, 70), (256, 144), (640, 360), (1920, 1080)] {
            let l = Layout::new(w, h);
            for (r, act) in [
                (l.play, Control::Toggle),
                (l.mute, Control::Mute),
                (l.cc, Control::Captions),
                (l.audio, Control::Audio),
                (l.fullscreen, Control::Fullscreen),
            ] {
                assert_eq!(l.hit(r.cx() as i16, r.cy() as i16), Some(act));
            }
            assert_eq!(l.drag(-5, Control::Seek(42)), Control::Seek(0));
            assert_eq!(l.drag(w as i16, Control::Seek(42)), Control::Seek(1000));
            if l.volume.w > 0 {
                assert_eq!(
                    l.hit(l.volume.x as i16, l.volume.cy() as i16),
                    Some(Control::Volume(0))
                );
                assert_eq!(l.drag(w as i16, Control::Volume(0)), Control::Volume(100));
            }
        }
    }
    #[test]
    fn menu_hits_use_visible_window_around_focus() {
        let l = Layout::new(640, 360);
        let (r, first, n) = l.menu_rows(12, 10);
        assert_eq!((first, n), (7, 5));
        assert_eq!(
            l.menu_hit(r.cx() as i16, (r.y + 4 + l.menu_row * 4 + 1) as i16, 12, 10),
            Some(10)
        );
        assert_eq!(l.menu_hit(r.cx() as i16, r.y as i16, 12, 10), None);
    }
}
