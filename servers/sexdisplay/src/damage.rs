//! One bounded rectangle per drain. Structural changes still request a full composite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub right: usize,
    pub bottom: usize,
}
impl Rect {
    #[inline]
    pub const fn area(self) -> usize {
        self.right.saturating_sub(self.x) * self.bottom.saturating_sub(self.y)
    }
    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        self.x <= other.x && self.y <= other.y && self.right >= other.right && self.bottom >= other.bottom
    }
    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self {
            x: if self.x < other.x { self.x } else { other.x },
            y: if self.y < other.y { self.y } else { other.y },
            right: if self.right > other.right { self.right } else { other.right },
            bottom: if self.bottom > other.bottom { self.bottom } else { other.bottom },
        }
    }
    /// True if `self` and `other` can merge with zero wasted pixels (same X span
    /// touching/overlapping in Y, or same Y span touching/overlapping in X).
    #[inline]
    pub const fn can_exact_merge(self, other: Self) -> bool {
        (self.x == other.x && self.right == other.right && self.y <= other.bottom && other.y <= self.bottom)
            || (self.y == other.y && self.bottom == other.bottom && self.x <= other.right && other.x <= self.right)
    }
    /// True if `self` and `other` overlap or touch.
    #[inline]
    pub const fn overlaps_or_touches(self, other: Self) -> bool {
        self.x <= other.right && other.x <= self.right && self.y <= other.bottom && other.y <= self.bottom
    }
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
            Some(old) => old.union(r),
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
    /// More pieces than fit (or sparse area >= bounding box): only the joined rectangle is right.
    over: bool,
    /// Every piece joined, the ones that did not fit too.
    all: Option<Rect>,
}
const NO_RECT: Rect = Rect { x: 0, y: 0, right: 0, bottom: 0 };
impl Bands {
    pub const fn new() -> Self { Self { parts: [NO_RECT; BANDS_MAX], n: 0, over: false, all: None } }
    pub fn is_empty(&self) -> bool { self.all.is_none() }
    fn remove_at(&mut self, idx: usize) {
        self.n -= 1;
        self.parts[idx] = self.parts[self.n];
        self.parts[self.n] = NO_RECT;
    }
    /// Add a rectangle, first folding it into the bands it duplicates, contains,
    /// is contained by, continues exactly (same span, touching), or overlaps with
    /// a union no larger than the two areas together. When no slot is left, only
    /// the joined rectangle is right (as before).
    pub fn add(&mut self, r: (usize, usize, usize, usize), width: usize, height: usize, bar: usize) {
        let mut d = Damage::new(bar);
        d.add(r, width, height);
        let Some(mut cur) = d.rect() else { return };
        self.all = Some(match self.all { None => cur, Some(o) => o.union(cur) });
        if self.over { return; }

        // Iteratively coalesce `cur` with any existing band that contains it,
        // is contained by it, merges collinearly with zero waste, or overlaps
        // with union area <= sum of areas.
        'coalesce: loop {
            for i in 0..self.n {
                let p = self.parts[i];
                if p.contains(cur) {
                    return;
                }
                if cur.contains(p) {
                    self.remove_at(i);
                    continue 'coalesce;
                }
                if p.can_exact_merge(cur) {
                    cur = p.union(cur);
                    self.remove_at(i);
                    continue 'coalesce;
                }
                if p.overlaps_or_touches(cur) {
                    let u = p.union(cur);
                    if u.area() <= p.area() + cur.area() {
                        cur = u;
                        self.remove_at(i);
                        continue 'coalesce;
                    }
                }
            }
            break;
        }

        if self.n < BANDS_MAX {
            self.parts[self.n] = cur;
            self.n += 1;
            return;
        }
        // Full (BANDS_MAX) and `cur` could not be coalesced with zero waste:
        // fall back to the joined bounding rectangle.
        self.over = true;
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
    pub fn pixels(&self) -> usize { self.parts().iter().map(|r| r.area()).sum() }
}

/// The bands this frame paints instead of the whole of its Damage rectangle,
/// when that rectangle is exactly their bounds (nothing else was asked for).
static mut SPARSE: Option<Bands> = None;
pub fn sparse_set(bands: Option<Bands>) { unsafe { *core::ptr::addr_of_mut!(SPARSE) = bands.filter(|b| !b.over && b.n > 0); } }
/// The pieces to paint for damage `rect`, when they stand for all of it.
pub fn sparse_for(rect: Rect) -> Option<Bands> {
    unsafe { core::ptr::addr_of!(SPARSE).read() }.filter(|b| b.bounds() == Some(rect))
}
