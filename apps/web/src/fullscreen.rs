// SPDX-License-Identifier: GPL-3.0-only

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Video {
    pub owner: u64,
    pub node: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct Request {
    pub id: u32,
    pub entering: bool,
    pub deadline: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// The largest centered video rectangle contained in the window.
pub(crate) fn fit((w, h): (i32, i32), (iw, ih): (usize, usize)) -> Option<Rect> {
    let (iw, ih) = (i32::try_from(iw).ok()? as i64, i32::try_from(ih).ok()? as i64);
    if w <= 0 || h <= 0 || iw == 0 || ih == 0 {
        return None;
    }
    let (dw, dh) = if w as i64 * ih <= h as i64 * iw {
        (w, ((w as i64 * ih / iw) as i32).max(1))
    } else {
        (((h as i64 * iw / ih) as i32).max(1), h)
    };
    Some(Rect { x: (w - dw) / 2, y: (h - dh) / 2, w: dw, h: dh })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Picture(Video),
    Button(Video),
}
#[derive(Default)]
pub(crate) struct Clicks {
    pressed: Option<Target>,
    previous: Option<(Video, i32, i32, u64)>,
}
impl Clicks {
    pub fn press(&mut self, target: Option<Target>) {
        self.pressed = target;
        if !matches!(target, Some(Target::Picture(_))) {
            self.previous = None;
        }
    }

    pub fn release(&mut self, at: Option<Target>, x: i32, y: i32, now: u64) -> Option<Video> {
        let pressed = self.pressed.take();
        if pressed != at {
            self.previous = None;
            return None;
        }
        match at? {
            Target::Button(video) => Some(video),
            Target::Picture(video) => {
                if self.previous.take().is_some_and(|(old, px, py, when)| {
                    old == video && x.abs_diff(px) <= 8 && y.abs_diff(py) <= 8
                        && now.saturating_sub(when) < 500
                }) {
                    Some(video)
                } else {
                    self.previous = Some((video, x, y, now));
                    None
                }
            }
        }
    }

    pub fn cancel(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_wide_tall_and_empty_video() {
        assert_eq!(fit((1920, 1080), (640, 480)), Some(Rect { x: 240, y: 0, w: 1440, h: 1080 }));
        assert_eq!(fit((1280, 800), (1920, 1080)), Some(Rect { x: 0, y: 40, w: 1280, h: 720 }));
        assert_eq!(fit((1080, 1920), (1080, 1920)), Some(Rect { x: 0, y: 0, w: 1080, h: 1920 }));
        assert_eq!(fit((1280, 800), (0, 1080)), None);
    }

    #[test]
    fn double_click_matches_video_document_and_position() {
        let mut clicks = Clicks::default();
        let video = Video { owner: 1, node: 10 };
        let other = Video { owner: 2, ..video };
        let click = |clicks: &mut Clicks, video, x, now| {
            let target = Some(Target::Picture(video));
            clicks.press(target);
            clicks.release(target, x, 12, now)
        };
        assert_eq!(click(&mut clicks, video, 20, 100), None);
        assert_eq!(click(&mut clicks, other, 20, 200), None);
        assert_eq!(click(&mut clicks, other, 40, 300), None);
        assert_eq!(click(&mut clicks, other, 42, 400), Some(other));
        assert_eq!(click(&mut clicks, other, 42, 410), None);
        assert_eq!(click(&mut clicks, other, 42, 910), None);
    }

    #[test]
    fn button_requires_a_complete_click() {
        let mut clicks = Clicks::default();
        let video = Video { owner: 1, node: 10 };
        let button = Some(Target::Button(video));
        clicks.press(button);
        assert_eq!(clicks.release(Some(Target::Picture(video)), 20, 12, 23), None);
        clicks.press(button);
        assert_eq!(clicks.release(button, 20, 12, 24), Some(video));
    }
}
