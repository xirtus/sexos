//! One bounded rectangle per drain. Structural changes still request a full composite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub right: usize,
    pub bottom: usize,
}
#[derive(Clone, Copy)]
pub struct Damage {
    rect: Option<Rect>,
    bar: usize,
}
impl Damage {
    pub const fn new(bar: usize) -> Self {
        Self { rect: None, bar }
    }
    pub fn add(&mut self, (x, y, w, h): (usize, usize, usize, usize), width: usize, height: usize) {
        let right = x.saturating_add(w).min(width);
        let bottom = y.saturating_add(h).min(height);
        let x = x.min(width);
        let y = y.max(self.bar).min(height);
        if x >= right || y >= bottom {
            return;
        }
        let r = Rect {
            x,
            y,
            right,
            bottom,
        };
        self.rect = Some(match self.rect {
            None => r,
            Some(old) => Rect {
                x: old.x.min(r.x),
                y: old.y.min(r.y),
                right: old.right.max(r.right),
                bottom: old.bottom.max(r.bottom),
            },
        });
    }
    pub fn rect(&self) -> Option<Rect> {
        self.rect
    }
}

/// Thin pieces of damage that are all that changed: a window's title bar and rim
/// when only its hover look changed. Two windows' pieces joined into one Damage
/// would cover both windows whole (the pointer crossing from one to the other
/// used to repaint about the whole screen); painted piece by piece they cost
/// a few thousand pixels.
pub const BANDS_MAX: usize = 8;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bands {
    parts: [Rect; BANDS_MAX],
    n: usize,
    /// More pieces than fit: only the joined rectangle is right.
    over: bool,
    /// Every piece joined, the ones that did not fit too.
    all: Option<Rect>,
}
const NO_RECT: Rect = Rect { x: 0, y: 0, right: 0, bottom: 0 };
impl Bands {
    pub const fn new() -> Self { Self { parts: [NO_RECT; BANDS_MAX], n: 0, over: false, all: None } }
    pub fn is_empty(&self) -> bool { self.all.is_none() }
    pub fn add(&mut self, r: (usize, usize, usize, usize), width: usize, height: usize, bar: usize) {
        let mut d = Damage::new(bar);
        d.add(r, width, height);
        let Some(r) = d.rect() else { return };
        self.all = Some(match self.all { None => r, Some(o) => Rect { x: o.x.min(r.x), y: o.y.min(r.y), right: o.right.max(r.right), bottom: o.bottom.max(r.bottom) } });
        if self.n == BANDS_MAX { self.over = true; return; }
        self.parts[self.n] = r;
        self.n += 1;
    }
    /// The four edges of window `(x, y, w, h)`: a top band `top` tall and side and
    /// bottom bands `edge` thick (both at least one pixel, at most the window).
    pub fn add_edges(&mut self, (x, y, w, h): (usize, usize, usize, usize), top: usize, edge: usize, width: usize, height: usize, bar: usize) {
        if w == 0 || h == 0 { return; }
        let (top, edge) = (top.clamp(1, h), edge.clamp(1, w.min(h)));
        self.add((x, y, w, top), width, height, bar);
        self.add((x, y + top, edge, h - top), width, height, bar);
        self.add((x + w - edge, y + top, edge, h - top), width, height, bar);
        let bottom = (h - edge).max(top);
        self.add((x, y + bottom, w, h - bottom), width, height, bar);
    }
    /// The joined rectangle, as one Damage would hold it.
    pub fn bounds(&self) -> Option<Rect> { self.all }
    pub fn parts(&self) -> &[Rect] { &self.parts[..self.n] }
    pub fn pixels(&self) -> usize { self.parts().iter().map(|r| (r.right - r.x) * (r.bottom - r.y)).sum() }
}

/// The bands this frame paints instead of the whole of its Damage rectangle,
/// when that rectangle is exactly their bounds (nothing else was asked for).
static mut SPARSE: Option<Bands> = None;
pub fn sparse_set(bands: Option<Bands>) { unsafe { *core::ptr::addr_of_mut!(SPARSE) = bands.filter(|b| !b.over && b.n > 0); } }
/// The pieces to paint for damage `rect`, when they stand for all of it.
pub fn sparse_for(rect: Rect) -> Option<Bands> {
    unsafe { core::ptr::addr_of!(SPARSE).read() }.filter(|b| b.bounds() == Some(rect))
}
