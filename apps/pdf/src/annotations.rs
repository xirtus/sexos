// SPDX-License-Identifier: GPL-3.0-only
//! PDF annotation layer: page-indexed markup, sticky notes, freehand ink, hit-testing,
//! and an append-only incremental PDF-style update serializer/deserializer so the
//! original PDF bytes remain completely untouched.

use std::collections::BTreeMap;
use std::fmt;

/// Magic header and footer framing an appended Vellum incremental annotation block.
/// Every line is valid inside a PDF comment (`%...`) or trailing incremental section,
/// leaving original PDF byte offsets strictly preserved.
const INC_BEGIN: &str = "%VELLUM-ANNOT-INC-V1";
const INC_END: &str = "%VELLUM-ANNOT-END";
const PDF_EOF: &str = "%%EOF";

/// 8-bit sRGBA color for annotations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const YELLOW_HIGHLIGHT: Self = Self::new(255, 235, 59, 128);
    pub const BLUE_UNDERLINE: Self = Self::new(33, 150, 243, 255);
    pub const RED_STRIKEOUT: Self = Self::new(244, 67, 54, 255);
    pub const AMBER_NOTE: Self = Self::new(255, 193, 7, 255);
    pub const INK_BLACK: Self = Self::new(24, 24, 24, 255);
}

/// 2D point in PDF page user-space coordinates (points, 1/72 inch).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Axis-aligned bounding rectangle in PDF page user-space (`x0 <= x1`, `y0 <= y1`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    /// Creates a normalized rectangle where `x0 <= x1` and `y0 <= y1`.
    pub fn new(ax: f32, ay: f32, bx: f32, by: f32) -> Self {
        Self {
            x0: ax.min(bx),
            y0: ay.min(by),
            x1: ax.max(bx),
            y1: ay.max(by),
        }
    }

    pub fn width(&self) -> f32 {
        (self.x1 - self.x0).max(0.0)
    }

    pub fn height(&self) -> f32 {
        (self.y1 - self.y0).max(0.0)
    }

    pub fn expand(&self, margin: f32) -> Self {
        Self::new(
            self.x0 - margin,
            self.y0 - margin,
            self.x1 + margin,
            self.y1 + margin,
        )
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x0 && p.x <= self.x1 && p.y >= self.y0 && p.y <= self.y1
    }

    pub fn intersects(&self, other: &Rect) -> bool {
        self.x0 <= other.x1 && self.x1 >= other.x0 && self.y0 <= other.y1 && self.y1 >= other.y0
    }

    pub fn union(&self, other: &Rect) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }
}

/// PDF QuadPoints quadrilateral (4 corners in page user space: UL, UR, LL, LR).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuadPoints {
    pub points: [Point; 4],
}

impl QuadPoints {
    pub const fn new(points: [Point; 4]) -> Self {
        Self { points }
    }

    /// Builds axis-aligned quad points from a rectangle (UL, UR, LL, LR).
    pub fn from_rect(r: Rect) -> Self {
        Self {
            points: [
                Point::new(r.x0, r.y1),
                Point::new(r.x1, r.y1),
                Point::new(r.x0, r.y0),
                Point::new(r.x1, r.y0),
            ],
        }
    }

    /// Computes the tight axis-aligned bounding rectangle around all 4 corners.
    pub fn bounding_rect(&self) -> Rect {
        let mut x0 = self.points[0].x;
        let mut x1 = self.points[0].x;
        let mut y0 = self.points[0].y;
        let mut y1 = self.points[0].y;
        for p in &self.points[1..] {
            x0 = x0.min(p.x);
            x1 = x1.max(p.x);
            y0 = y0.min(p.y);
            y1 = y1.max(p.y);
        }
        Rect { x0, y0, x1, y1 }
    }

    /// Point-in-quad test using the two triangles `(p0, p1, p3)` and `(p0, p3, p2)`
    /// (PDF QuadPoints order: UL=0, UR=1, LL=2, LR=3), with optional tolerance fallback
    /// against the expanded bounding box.
    pub fn contains(&self, p: Point, tolerance: f32) -> bool {
        let bbox = self.bounding_rect().expand(tolerance.max(0.0));
        if !bbox.contains(p) {
            return false;
        }
        let [ul, ur, ll, lr] = self.points;
        if point_in_triangle(p, ul, ur, lr) || point_in_triangle(p, ul, lr, ll) {
            return true;
        }
        if tolerance > 0.0 {
            let edges = [(ul, ur), (ur, lr), (lr, ll), (ll, ul)];
            return edges
                .iter()
                .any(|&(a, b)| dist_sq_point_segment(p, a, b) <= tolerance * tolerance);
        }
        false
    }
}

/// A single freehand ink stroke (polyline + stroke width in user-space points).
#[derive(Clone, Debug, PartialEq)]
pub struct InkStroke {
    pub points: Vec<Point>,
    pub width: f32,
}

impl InkStroke {
    pub fn new(points: Vec<Point>, width: f32) -> Self {
        Self {
            points,
            width: width.max(0.5),
        }
    }

    pub fn bounding_rect(&self) -> Option<Rect> {
        let first = *self.points.first()?;
        let mut r = Rect::new(first.x, first.y, first.x, first.y);
        for &p in &self.points[1..] {
            r.x0 = r.x0.min(p.x);
            r.y0 = r.y0.min(p.y);
            r.x1 = r.x1.max(p.x);
            r.y1 = r.y1.max(p.y);
        }
        Some(r.expand(self.width * 0.5))
    }

    pub fn hit_test(&self, p: Point, tolerance: f32) -> bool {
        if self.points.is_empty() {
            return false;
        }
        let thresh = self.width * 0.5 + tolerance.max(0.0);
        let thresh_sq = thresh * thresh;
        if self.points.len() == 1 {
            let dx = p.x - self.points[0].x;
            let dy = p.y - self.points[0].y;
            return dx * dx + dy * dy <= thresh_sq;
        }
        self.points
            .windows(2)
            .any(|w| dist_sq_point_segment(p, w[0], w[1]) <= thresh_sq)
    }
}

/// Supported PDF annotation kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AnnotationKind {
    Highlight,
    Underline,
    Strikeout,
    StickyNote,
    FreehandInk,
}

impl AnnotationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Highlight => "Highlight",
            Self::Underline => "Underline",
            Self::Strikeout => "Strikeout",
            Self::StickyNote => "StickyNote",
            Self::FreehandInk => "FreehandInk",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "Highlight" => Some(Self::Highlight),
            "Underline" => Some(Self::Underline),
            "Strikeout" => Some(Self::Strikeout),
            "StickyNote" => Some(Self::StickyNote),
            "FreehandInk" => Some(Self::FreehandInk),
            _ => None,
        }
    }
}

/// A single PDF annotation bound to a 0-based page index.
#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    pub id: u64,
    pub page: usize,
    pub kind: AnnotationKind,
    pub color: Rgba,
    /// Bounding rectangle in page user-space coordinates.
    pub rect: Rect,
    /// Optional quad-points for text markup annotations (`Highlight`, `Underline`, `Strikeout`).
    pub quads: Vec<QuadPoints>,
    /// Optional ink strokes for `FreehandInk` annotations.
    pub strokes: Vec<InkStroke>,
    pub author: String,
    /// Creation timestamp (seconds since UNIX epoch).
    pub timestamp: u64,
    /// Optional text note / comment body.
    pub note: String,
}

impl Annotation {
    /// Creates a new annotation with `id = 0` (assigned when inserted into `AnnotationStore`).
    pub fn new(
        page: usize,
        kind: AnnotationKind,
        color: Rgba,
        rect: Rect,
        author: impl Into<String>,
        timestamp: u64,
        note: impl Into<String>,
    ) -> Self {
        Self {
            id: 0,
            page,
            kind,
            color,
            rect,
            quads: Vec::new(),
            strokes: Vec::new(),
            author: author.into(),
            timestamp,
            note: note.into(),
        }
    }

    /// Builder helper to attach quad-points and update the bounding rect.
    pub fn with_quads(mut self, quads: Vec<QuadPoints>) -> Self {
        if let Some(first) = quads.first() {
            let mut r = first.bounding_rect();
            for q in &quads[1..] {
                r = r.union(&q.bounding_rect());
            }
            self.rect = r;
        }
        self.quads = quads;
        self
    }

    /// Builder helper to attach ink strokes and update the bounding rect.
    pub fn with_strokes(mut self, strokes: Vec<InkStroke>) -> Self {
        let mut bounds: Option<Rect> = None;
        for s in &strokes {
            if let Some(sr) = s.bounding_rect() {
                bounds = Some(match bounds {
                    Some(b) => b.union(&sr),
                    None => sr,
                });
            }
        }
        if let Some(r) = bounds {
            self.rect = r;
        }
        self.strokes = strokes;
        self
    }

    /// Tests whether a user-space point hits this annotation within `tolerance` points.
    pub fn hit_test(&self, p: Point, tolerance: f32) -> bool {
        let tol = tolerance.max(0.0);
        if !self.rect.expand(tol).contains(p) {
            return false;
        }
        match self.kind {
            AnnotationKind::Highlight | AnnotationKind::Underline | AnnotationKind::Strikeout => {
                if self.quads.is_empty() {
                    self.rect.expand(tol).contains(p)
                } else {
                    self.quads.iter().any(|q| q.contains(p, tol))
                }
            }
            AnnotationKind::StickyNote => self.rect.expand(tol).contains(p),
            AnnotationKind::FreehandInk => {
                if self.strokes.is_empty() {
                    self.rect.expand(tol).contains(p)
                } else {
                    self.strokes.iter().any(|s| s.hit_test(p, tol))
                }
            }
        }
    }
}

/// One append-only revision entry recorded by `AnnotationStore`.
#[derive(Clone, Debug, PartialEq)]
pub enum RevisionOp {
    Add(Annotation),
    Update(Annotation),
    Delete { id: u64, page: usize, timestamp: u64 },
}

/// Errors returned when deserializing incremental annotation updates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnnotCodecError {
    MalformedBlock(String),
    ChecksumMismatch { expected: u64, actual: u64 },
    InvalidField(String),
}

impl fmt::Display for AnnotCodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedBlock(msg) => write!(f, "malformed annotation block: {msg}"),
            Self::ChecksumMismatch { expected, actual } => {
                write!(
                    f,
                    "annotation checksum mismatch: expected {expected:016x}, got {actual:016x}"
                )
            }
            Self::InvalidField(msg) => write!(f, "invalid annotation field: {msg}"),
        }
    }
}

/// Page-indexed annotation store with an append-only revision log for incremental PDF saves.
#[derive(Clone, Debug, Default)]
pub struct AnnotationStore {
    next_id: u64,
    /// Primary storage by annotation ID.
    by_id: BTreeMap<u64, Annotation>,
    /// Secondary page index: `page -> ordered annotation IDs`.
    by_page: BTreeMap<usize, Vec<u64>>,
    /// Complete revision history (replayed or recorded in this session).
    revision_log: Vec<RevisionOp>,
    /// Index in `revision_log` of the first uncommitted op (for delta incremental saves).
    flushed_len: usize,
    /// Number of incremental revision blocks applied/emitted.
    revision_number: u64,
}

impl AnnotationStore {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            by_id: BTreeMap::new(),
            by_page: BTreeMap::new(),
            revision_log: Vec::new(),
            flushed_len: 0,
            revision_number: 0,
        }
    }

    /// Adds a new annotation, assigns a unique ID, indexes it by page, and logs an `Add` op.
    pub fn add(&mut self, mut annot: Annotation) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        annot.id = id;
        let page = annot.page;
        self.by_page.entry(page).or_default().push(id);
        self.by_id.insert(id, annot.clone());
        self.revision_log.push(RevisionOp::Add(annot));
        id
    }

    /// Retrieves an annotation by ID.
    pub fn get(&self, id: u64) -> Option<&Annotation> {
        self.by_id.get(&id)
    }

    /// Replaces an existing annotation (preserving its ID) and logs an `Update` op.
    /// Returns `false` if `annot.id` does not exist.
    pub fn update(&mut self, annot: Annotation) -> bool {
        let Some(prev) = self.by_id.get(&annot.id) else {
            return false;
        };
        let old_page = prev.page;
        let new_page = annot.page;
        if old_page != new_page {
            if let Some(list) = self.by_page.get_mut(&old_page) {
                list.retain(|&x| x != annot.id);
                if list.is_empty() {
                    self.by_page.remove(&old_page);
                }
            }
            self.by_page.entry(new_page).or_default().push(annot.id);
        }
        self.by_id.insert(annot.id, annot.clone());
        self.revision_log.push(RevisionOp::Update(annot));
        true
    }

    /// Updates an annotation's note body and timestamp. Returns `false` if not found.
    pub fn update_note(&mut self, id: u64, note: impl Into<String>, timestamp: u64) -> bool {
        let Some(mut annot) = self.by_id.get(&id).cloned() else {
            return false;
        };
        annot.note = note.into();
        annot.timestamp = timestamp;
        self.update(annot)
    }

    /// Updates an annotation's RGBA color and timestamp. Returns `false` if not found.
    pub fn update_color(&mut self, id: u64, color: Rgba, timestamp: u64) -> bool {
        let Some(mut annot) = self.by_id.get(&id).cloned() else {
            return false;
        };
        annot.color = color;
        annot.timestamp = timestamp;
        self.update(annot)
    }

    /// Removes an annotation by ID and logs a `Delete` op.
    pub fn remove(&mut self, id: u64, timestamp: u64) -> Option<Annotation> {
        let removed = self.by_id.remove(&id)?;
        if let Some(list) = self.by_page.get_mut(&removed.page) {
            list.retain(|&x| x != id);
            if list.is_empty() {
                self.by_page.remove(&removed.page);
            }
        }
        self.revision_log.push(RevisionOp::Delete {
            id,
            page: removed.page,
            timestamp,
        });
        Some(removed)
    }

    /// Returns all annotations on `page` in insertion order.
    pub fn for_page(&self, page: usize) -> Vec<&Annotation> {
        self.by_page
            .get(&page)
            .map(|ids| ids.iter().filter_map(|id| self.by_id.get(id)).collect())
            .unwrap_or_default()
    }

    /// Returns all annotations on `page` matching `kind`.
    pub fn for_page_kind(&self, page: usize, kind: AnnotationKind) -> Vec<&Annotation> {
        self.for_page(page)
            .into_iter()
            .filter(|a| a.kind == kind)
            .collect()
    }

    /// Hit-tests `point` on `page` with `tolerance` (in PDF user-space points).
    /// Returns hits ordered top-most (most recently added) first.
    pub fn hit_test(&self, page: usize, point: Point, tolerance: f32) -> Vec<&Annotation> {
        let Some(ids) = self.by_page.get(&page) else {
            return Vec::new();
        };
        ids.iter()
            .rev()
            .filter_map(|id| self.by_id.get(id))
            .filter(|a| a.hit_test(point, tolerance))
            .collect()
    }

    /// Returns all annotations on `page` whose bounding rect intersects `query`.
    pub fn hit_test_rect(&self, page: usize, query: Rect) -> Vec<&Annotation> {
        self.for_page(page)
            .into_iter()
            .filter(|a| a.rect.intersects(&query))
            .collect()
    }

    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    pub fn pages_with_annotations(&self) -> Vec<usize> {
        self.by_page.keys().copied().collect()
    }

    pub fn revision_number(&self) -> u64 {
        self.revision_number
    }

    pub fn pending_ops_len(&self) -> usize {
        self.revision_log.len().saturating_sub(self.flushed_len)
    }

    /// Appends only the uncommitted revision ops since the last flush onto `pdf_bytes`,
    /// returning the updated PDF bytes without modifying any byte of `pdf_bytes`.
    /// If there are no pending ops, returns `pdf_bytes.to_vec()` unchanged.
    pub fn append_incremental_update(&mut self, pdf_bytes: &[u8]) -> Vec<u8> {
        if self.flushed_len >= self.revision_log.len() {
            return pdf_bytes.to_vec();
        }
        let delta = &self.revision_log[self.flushed_len..];
        let next_rev = self.revision_number + 1;
        let block = encode_revision_block(next_rev, delta);
        let mut out = Vec::with_capacity(pdf_bytes.len() + block.len());
        out.extend_from_slice(pdf_bytes);
        out.extend_from_slice(block.as_bytes());
        self.flushed_len = self.revision_log.len();
        self.revision_number = next_rev;
        out
    }

    /// Serializes the full current state as a single fresh incremental block appended
    /// to `original_pdf_bytes` (useful when compacting history onto the base PDF).
    pub fn append_snapshot_update(&self, original_pdf_bytes: &[u8]) -> Vec<u8> {
        let ops: Vec<RevisionOp> = self
            .by_id
            .values()
            .cloned()
            .map(RevisionOp::Add)
            .collect();
        let block = encode_revision_block(self.revision_number.max(1), &ops);
        let mut out = Vec::with_capacity(original_pdf_bytes.len() + block.len());
        out.extend_from_slice(original_pdf_bytes);
        out.extend_from_slice(block.as_bytes());
        out
    }

    /// Reconstructs an `AnnotationStore` by scanning and replaying all appended
    /// incremental annotation blocks in `pdf_bytes`.
    pub fn load_from_pdf_bytes(pdf_bytes: &[u8]) -> Result<Self, AnnotCodecError> {
        let mut store = Self::new();
        let needle = INC_BEGIN.as_bytes();
        let mut pos = 0usize;

        while let Some(rel) = find_subslice(&pdf_bytes[pos..], needle) {
            let start = pos + rel;
            let end_needle = INC_END.as_bytes();
            let Some(end_rel) = find_subslice(&pdf_bytes[start..], end_needle) else {
                return Err(AnnotCodecError::MalformedBlock(
                    "missing %VELLUM-ANNOT-END terminator".into(),
                ));
            };
            let end = start + end_rel + end_needle.len();
            let block_str = std::str::from_utf8(&pdf_bytes[start..end])
                .map_err(|_| AnnotCodecError::MalformedBlock("non-UTF-8 block".into()))?;
            let (rev, ops) = decode_revision_block(block_str)?;
            for op in ops {
                store.apply_replayed_op(op);
            }
            store.revision_number = store.revision_number.max(rev);
            pos = end;
        }

        store.flushed_len = store.revision_log.len();
        Ok(store)
    }

    /// Returns the slice of `pdf_bytes` strictly before the first appended Vellum
    /// annotation block (i.e. the untouched original PDF prefix).
    pub fn original_pdf_slice(pdf_bytes: &[u8]) -> &[u8] {
        match find_subslice(pdf_bytes, INC_BEGIN.as_bytes()) {
            Some(idx) => &pdf_bytes[..idx],
            None => pdf_bytes,
        }
    }

    fn apply_replayed_op(&mut self, op: RevisionOp) {
        match op {
            RevisionOp::Add(annot) => {
                if annot.id >= self.next_id {
                    self.next_id = annot.id + 1;
                }
                let id = annot.id;
                let page = annot.page;
                if let Some(prev) = self.by_id.insert(id, annot.clone()) {
                    if prev.page != page {
                        if let Some(list) = self.by_page.get_mut(&prev.page) {
                            list.retain(|&x| x != id);
                            if list.is_empty() {
                                self.by_page.remove(&prev.page);
                            }
                        }
                    }
                }
                let list = self.by_page.entry(page).or_default();
                if !list.contains(&id) {
                    list.push(id);
                }
                self.revision_log.push(RevisionOp::Add(annot));
            }
            RevisionOp::Update(annot) => {
                if annot.id >= self.next_id {
                    self.next_id = annot.id + 1;
                }
                let id = annot.id;
                let new_page = annot.page;
                if let Some(prev) = self.by_id.get(&id) {
                    let old_page = prev.page;
                    if old_page != new_page {
                        if let Some(list) = self.by_page.get_mut(&old_page) {
                            list.retain(|&x| x != id);
                            if list.is_empty() {
                                self.by_page.remove(&old_page);
                            }
                        }
                    }
                }
                let list = self.by_page.entry(new_page).or_default();
                if !list.contains(&id) {
                    list.push(id);
                }
                self.by_id.insert(id, annot.clone());
                self.revision_log.push(RevisionOp::Update(annot));
            }
            RevisionOp::Delete {
                id,
                page,
                timestamp,
            } => {
                if let Some(removed) = self.by_id.remove(&id) {
                    if let Some(list) = self.by_page.get_mut(&removed.page) {
                        list.retain(|&x| x != id);
                        if list.is_empty() {
                            self.by_page.remove(&removed.page);
                        }
                    }
                }
                self.revision_log.push(RevisionOp::Delete {
                    id,
                    page,
                    timestamp,
                });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Geometry helpers
// ---------------------------------------------------------------------------

fn sign_2d(p1: Point, p2: Point, p3: Point) -> f32 {
    (p1.x - p3.x) * (p2.y - p3.y) - (p2.x - p3.x) * (p1.y - p3.y)
}

fn point_in_triangle(p: Point, a: Point, b: Point, c: Point) -> bool {
    let d1 = sign_2d(p, a, b);
    let d2 = sign_2d(p, b, c);
    let d3 = sign_2d(p, c, a);
    let has_neg = (d1 < 0.0) || (d2 < 0.0) || (d3 < 0.0);
    let has_pos = (d1 > 0.0) || (d2 > 0.0) || (d3 > 0.0);
    !(has_neg && has_pos)
}

fn dist_sq_point_segment(p: Point, a: Point, b: Point) -> f32 {
    let vx = b.x - a.x;
    let vy = b.y - a.y;
    let wx = p.x - a.x;
    let wy = p.y - a.y;
    let len_sq = vx * vx + vy * vy;
    if len_sq <= f32::EPSILON {
        return wx * wx + wy * wy;
    }
    let t = ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0);
    let proj_x = a.x + t * vx;
    let proj_y = a.y + t * vy;
    let dx = p.x - proj_x;
    let dy = p.y - proj_y;
    dx * dx + dy * dy
}

// ---------------------------------------------------------------------------
// Incremental PDF-style codec
// ---------------------------------------------------------------------------

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn escape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '|' => out.push_str("\\p"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_field(s: &str) -> Result<String, AnnotCodecError> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('p') => out.push('|'),
                _ => {
                    return Err(AnnotCodecError::InvalidField(
                        "invalid escape sequence".into(),
                    ))
                }
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

fn encode_f32(v: f32) -> String {
    format!("{:08x}", v.to_bits())
}

fn decode_f32(s: &str) -> Result<f32, AnnotCodecError> {
    u32::from_str_radix(s, 16)
        .map(f32::from_bits)
        .map_err(|_| AnnotCodecError::InvalidField(format!("bad f32 hex: {s}")))
}

fn encode_quads(quads: &[QuadPoints]) -> String {
    quads
        .iter()
        .map(|q| {
            q.points
                .iter()
                .map(|p| format!("{},{}", encode_f32(p.x), encode_f32(p.y)))
                .collect::<Vec<_>>()
                .join(",")
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn decode_quads(s: &str) -> Result<Vec<QuadPoints>, AnnotCodecError> {
    if s.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for item in s.split(';') {
        let nums: Vec<&str> = item.split(',').collect();
        if nums.len() != 8 {
            return Err(AnnotCodecError::InvalidField(
                "quad must have 8 coordinates".into(),
            ));
        }
        let mut pts = [Point::new(0.0, 0.0); 4];
        for i in 0..4 {
            pts[i] = Point::new(decode_f32(nums[i * 2])?, decode_f32(nums[i * 2 + 1])?);
        }
        out.push(QuadPoints::new(pts));
    }
    Ok(out)
}

fn encode_strokes(strokes: &[InkStroke]) -> String {
    strokes
        .iter()
        .map(|st| {
            let pts = st
                .points
                .iter()
                .map(|p| format!("{},{}", encode_f32(p.x), encode_f32(p.y)))
                .collect::<Vec<_>>()
                .join(",");
            format!("{}:{}", encode_f32(st.width), pts)
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn decode_strokes(s: &str) -> Result<Vec<InkStroke>, AnnotCodecError> {
    if s.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for item in s.split(';') {
        let Some((w_str, pts_str)) = item.split_once(':') else {
            return Err(AnnotCodecError::InvalidField(
                "stroke missing width separator".into(),
            ));
        };
        let width = decode_f32(w_str)?;
        let mut points = Vec::new();
        if !pts_str.is_empty() {
            let nums: Vec<&str> = pts_str.split(',').collect();
            if nums.len() % 2 != 0 {
                return Err(AnnotCodecError::InvalidField(
                    "stroke has odd coordinate count".into(),
                ));
            }
            for pair in nums.chunks_exact(2) {
                points.push(Point::new(decode_f32(pair[0])?, decode_f32(pair[1])?));
            }
        }
        out.push(InkStroke::new(points, width));
    }
    Ok(out)
}

fn encode_annot_line(tag: &str, a: &Annotation) -> String {
    format!(
        "%{tag}|{}|{}|{}|{:02x}{:02x}{:02x}{:02x}|{},{},{},{}|{}|{}|{}|{}|{}",
        a.id,
        a.page,
        a.kind.as_str(),
        a.color.r,
        a.color.g,
        a.color.b,
        a.color.a,
        encode_f32(a.rect.x0),
        encode_f32(a.rect.y0),
        encode_f32(a.rect.x1),
        encode_f32(a.rect.y1),
        encode_quads(&a.quads),
        encode_strokes(&a.strokes),
        escape_field(&a.author),
        a.timestamp,
        escape_field(&a.note),
    )
}

fn decode_annot_fields(parts: &[&str]) -> Result<Annotation, AnnotCodecError> {
    if parts.len() != 11 {
        return Err(AnnotCodecError::InvalidField(format!(
            "expected 11 fields, got {}",
            parts.len()
        )));
    }
    let id = parts[1]
        .parse::<u64>()
        .map_err(|_| AnnotCodecError::InvalidField("bad id".into()))?;
    let page = parts[2]
        .parse::<usize>()
        .map_err(|_| AnnotCodecError::InvalidField("bad page".into()))?;
    let kind = AnnotationKind::parse(parts[3])
        .ok_or_else(|| AnnotCodecError::InvalidField(format!("unknown kind: {}", parts[3])))?;
    if parts[4].len() != 8 {
        return Err(AnnotCodecError::InvalidField("bad rgba hex".into()));
    }
    let r = u8::from_str_radix(&parts[4][0..2], 16)
        .map_err(|_| AnnotCodecError::InvalidField("bad r".into()))?;
    let g = u8::from_str_radix(&parts[4][2..4], 16)
        .map_err(|_| AnnotCodecError::InvalidField("bad g".into()))?;
    let b = u8::from_str_radix(&parts[4][4..6], 16)
        .map_err(|_| AnnotCodecError::InvalidField("bad b".into()))?;
    let a = u8::from_str_radix(&parts[4][6..8], 16)
        .map_err(|_| AnnotCodecError::InvalidField("bad a".into()))?;
    let rect_parts: Vec<&str> = parts[5].split(',').collect();
    if rect_parts.len() != 4 {
        return Err(AnnotCodecError::InvalidField("bad rect".into()));
    }
    let rect = Rect {
        x0: decode_f32(rect_parts[0])?,
        y0: decode_f32(rect_parts[1])?,
        x1: decode_f32(rect_parts[2])?,
        y1: decode_f32(rect_parts[3])?,
    };
    let quads = decode_quads(parts[6])?;
    let strokes = decode_strokes(parts[7])?;
    let author = unescape_field(parts[8])?;
    let timestamp = parts[9]
        .parse::<u64>()
        .map_err(|_| AnnotCodecError::InvalidField("bad timestamp".into()))?;
    let note = unescape_field(parts[10])?;
    Ok(Annotation {
        id,
        page,
        kind,
        color: Rgba::new(r, g, b, a),
        rect,
        quads,
        strokes,
        author,
        timestamp,
        note,
    })
}

fn encode_revision_block(rev: u64, ops: &[RevisionOp]) -> String {
    let mut payload = String::new();
    payload.push_str(&format!("%REV|{rev}|{}\n", ops.len()));
    for op in ops {
        match op {
            RevisionOp::Add(a) => {
                payload.push_str(&encode_annot_line("ADD", a));
                payload.push('\n');
            }
            RevisionOp::Update(a) => {
                payload.push_str(&encode_annot_line("UPD", a));
                payload.push('\n');
            }
            RevisionOp::Delete {
                id,
                page,
                timestamp,
            } => {
                payload.push_str(&format!("%DEL|{id}|{page}|{timestamp}\n"));
            }
        }
    }
    let checksum = fnv1a_64(payload.as_bytes());
    format!("{INC_BEGIN}\n{payload}%CRC|{checksum:016x}\n{INC_END}\n{PDF_EOF}\n")
}

fn decode_revision_block(block: &str) -> Result<(u64, Vec<RevisionOp>), AnnotCodecError> {
    let lines: Vec<&str> = block.lines().collect();
    if lines.len() < 4 || lines[0] != INC_BEGIN || *lines.last().unwrap() != INC_END {
        return Err(AnnotCodecError::MalformedBlock(
            "invalid block framing".into(),
        ));
    }
    let crc_line = lines[lines.len() - 2];
    let Some(crc_hex) = crc_line.strip_prefix("%CRC|") else {
        return Err(AnnotCodecError::MalformedBlock("missing %CRC line".into()));
    };
    let expected_crc = u64::from_str_radix(crc_hex, 16)
        .map_err(|_| AnnotCodecError::MalformedBlock("bad %CRC hex".into()))?;

    let body_lines = &lines[1..lines.len() - 2];
    let mut payload = String::new();
    for line in body_lines {
        payload.push_str(line);
        payload.push('\n');
    }
    let actual_crc = fnv1a_64(payload.as_bytes());
    if actual_crc != expected_crc {
        return Err(AnnotCodecError::ChecksumMismatch {
            expected: expected_crc,
            actual: actual_crc,
        });
    }

    let rev_parts: Vec<&str> = body_lines[0].split('|').collect();
    if rev_parts.len() != 3 || rev_parts[0] != "%REV" {
        return Err(AnnotCodecError::MalformedBlock("missing %REV header".into()));
    }
    let rev = rev_parts[1]
        .parse::<u64>()
        .map_err(|_| AnnotCodecError::InvalidField("bad rev number".into()))?;
    let expected_ops = rev_parts[2]
        .parse::<usize>()
        .map_err(|_| AnnotCodecError::InvalidField("bad op count".into()))?;

    let mut ops = Vec::with_capacity(expected_ops);
    for &line in &body_lines[1..] {
        let parts: Vec<&str> = line.split('|').collect();
        match parts.first().copied() {
            Some("%ADD") => ops.push(RevisionOp::Add(decode_annot_fields(&parts)?)),
            Some("%UPD") => ops.push(RevisionOp::Update(decode_annot_fields(&parts)?)),
            Some("%DEL") => {
                if parts.len() != 4 {
                    return Err(AnnotCodecError::InvalidField("bad %DEL record".into()));
                }
                let id = parts[1]
                    .parse::<u64>()
                    .map_err(|_| AnnotCodecError::InvalidField("bad del id".into()))?;
                let page = parts[2]
                    .parse::<usize>()
                    .map_err(|_| AnnotCodecError::InvalidField("bad del page".into()))?;
                let timestamp = parts[3]
                    .parse::<u64>()
                    .map_err(|_| AnnotCodecError::InvalidField("bad del ts".into()))?;
                ops.push(RevisionOp::Delete {
                    id,
                    page,
                    timestamp,
                });
            }
            _ => {
                return Err(AnnotCodecError::MalformedBlock(format!(
                    "unknown op line: {line}"
                )))
            }
        }
    }
    if ops.len() != expected_ops {
        return Err(AnnotCodecError::MalformedBlock(format!(
            "op count mismatch: expected {expected_ops}, got {}",
            ops.len()
        )));
    }
    Ok((rev, ops))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crud_and_page_indexing_across_all_kinds() {
        let mut store = AnnotationStore::new();
        assert!(store.is_empty());

        let h_id = store.add(
            Annotation::new(
                0,
                AnnotationKind::Highlight,
                Rgba::YELLOW_HIGHLIGHT,
                Rect::new(10.0, 20.0, 110.0, 34.0),
                "Alice",
                1_700_000_001,
                "Key thesis",
            )
            .with_quads(vec![QuadPoints::from_rect(Rect::new(10.0, 20.0, 110.0, 34.0))]),
        );

        let u_id = store.add(Annotation::new(
            0,
            AnnotationKind::Underline,
            Rgba::BLUE_UNDERLINE,
            Rect::new(10.0, 40.0, 90.0, 52.0),
            "Alice",
            1_700_000_002,
            "",
        ));

        let s_id = store.add(Annotation::new(
            1,
            AnnotationKind::Strikeout,
            Rgba::RED_STRIKEOUT,
            Rect::new(20.0, 100.0, 140.0, 112.0),
            "Bob",
            1_700_000_003,
            "Deprecated clause",
        ));

        let n_id = store.add(Annotation::new(
            2,
            AnnotationKind::StickyNote,
            Rgba::AMBER_NOTE,
            Rect::new(300.0, 400.0, 324.0, 424.0),
            "Carol",
            1_700_000_004,
            "Verify citation\nwith appendix | page 9",
        ));

        let ink_id = store.add(
            Annotation::new(
                2,
                AnnotationKind::FreehandInk,
                Rgba::INK_BLACK,
                Rect::new(0.0, 0.0, 0.0, 0.0),
                "Carol",
                1_700_000_005,
                "Margin sketch",
            )
            .with_strokes(vec![InkStroke::new(
                vec![Point::new(50.0, 50.0), Point::new(80.0, 90.0)],
                3.0,
            )]),
        );

        assert_eq!(store.len(), 5);
        assert_eq!(store.pages_with_annotations(), vec![0, 1, 2]);
        assert_eq!(store.for_page(0).len(), 2);
        assert_eq!(store.for_page_kind(0, AnnotationKind::Underline).len(), 1);
        assert_eq!(store.for_page(2).len(), 2);
        assert_eq!(store.get(h_id).unwrap().kind, AnnotationKind::Highlight);
        assert_eq!(store.get(u_id).unwrap().kind, AnnotationKind::Underline);
        assert_eq!(store.get(s_id).unwrap().kind, AnnotationKind::Strikeout);
        assert_eq!(store.get(n_id).unwrap().kind, AnnotationKind::StickyNote);
        assert_eq!(store.get(ink_id).unwrap().kind, AnnotationKind::FreehandInk);

        // Update note & color
        assert!(store.update_note(n_id, "Updated citation", 1_700_000_010));
        assert!(store.update_color(u_id, Rgba::new(0, 200, 100, 255), 1_700_000_011));
        assert_eq!(store.get(n_id).unwrap().note, "Updated citation");
        assert_eq!(store.get(u_id).unwrap().color, Rgba::new(0, 200, 100, 255));

        // Move annotation across pages via `update`
        let mut moved = store.get(s_id).unwrap().clone();
        moved.page = 4;
        assert!(store.update(moved));
        assert!(store.for_page(1).is_empty());
        assert_eq!(store.for_page(4).len(), 1);

        // Remove
        let removed = store.remove(u_id, 1_700_000_020).unwrap();
        assert_eq!(removed.id, u_id);
        assert!(store.get(u_id).is_none());
        assert_eq!(store.len(), 4);
    }

    #[test]
    fn hit_testing_quads_notes_and_ink_strokes() {
        let mut store = AnnotationStore::new();

        // Multi-line highlight with two separated quads (gap in between).
        let q1 = QuadPoints::from_rect(Rect::new(10.0, 100.0, 200.0, 114.0));
        let q2 = QuadPoints::from_rect(Rect::new(10.0, 80.0, 120.0, 94.0));
        let hl_id = store.add(
            Annotation::new(
                0,
                AnnotationKind::Highlight,
                Rgba::YELLOW_HIGHLIGHT,
                Rect::new(0.0, 0.0, 0.0, 0.0),
                "Reader",
                100,
                "",
            )
            .with_quads(vec![q1, q2]),
        );

        // Freehand diagonal ink stroke from (10, 10) to (110, 110).
        let ink_id = store.add(
            Annotation::new(
                0,
                AnnotationKind::FreehandInk,
                Rgba::INK_BLACK,
                Rect::new(0.0, 0.0, 0.0, 0.0),
                "Reader",
                101,
                "",
            )
            .with_strokes(vec![InkStroke::new(
                vec![Point::new(10.0, 10.0), Point::new(110.0, 110.0)],
                4.0,
            )]),
        );

        // Point inside first highlight quad (and away from diagonal).
        let hits = store.hit_test(0, Point::new(180.0, 107.0), 0.5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, hl_id);

        // Point in the empty gap between q1 and q2 (away from ink diagonal) misses highlight.
        let gap_hits = store.hit_test(0, Point::new(180.0, 97.0), 0.5);
        assert!(gap_hits.is_empty());

        // Point directly on ink stroke at (60, 60) hits ink (top-most).
        let ink_hits = store.hit_test(0, Point::new(60.0, 60.0), 1.0);
        assert_eq!(ink_hits.len(), 1);
        assert_eq!(ink_hits[0].id, ink_id);

        // Point at (107, 107) hits both ink and highlight, with ink (newer) first.
        let both = store.hit_test(0, Point::new(107.0, 107.0), 1.0);
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].id, ink_id);
        assert_eq!(both[1].id, hl_id);

        // Rect query
        let rect_hits = store.hit_test_rect(0, Rect::new(0.0, 0.0, 50.0, 50.0));
        assert_eq!(rect_hits.len(), 1);
        assert_eq!(rect_hits[0].id, ink_id);
    }

    #[test]
    fn incremental_pdf_round_trip_preserves_original_bytes() {
        let original_pdf = crate::sample::document();
        let orig_len = original_pdf.len();

        let mut store = AnnotationStore::new();
        let id1 = store.add(
            Annotation::new(
                0,
                AnnotationKind::Highlight,
                Rgba::YELLOW_HIGHLIGHT,
                Rect::new(72.0, 700.0, 260.0, 716.0),
                "Ada | Lovelace",
                1_700_100_000,
                "Line 1\nLine 2 \\ escaped",
            )
            .with_quads(vec![QuadPoints::from_rect(Rect::new(
                72.0, 700.0, 260.0, 716.0,
            ))]),
        );
        let id2 = store.add(
            Annotation::new(
                1,
                AnnotationKind::FreehandInk,
                Rgba::INK_BLACK,
                Rect::new(0.0, 0.0, 0.0, 0.0),
                "Grace",
                1_700_100_005,
                "Arrow",
            )
            .with_strokes(vec![InkStroke::new(
                vec![
                    Point::new(12.5, 24.25),
                    Point::new(36.75, 48.5),
                    Point::new(50.0, 40.0),
                ],
                2.5,
            )]),
        );

        // First incremental save.
        let rev1_bytes = store.append_incremental_update(&original_pdf);
        assert_eq!(&rev1_bytes[..orig_len], original_pdf.as_slice());
        assert_eq!(AnnotationStore::original_pdf_slice(&rev1_bytes), original_pdf.as_slice());
        assert_eq!(store.revision_number(), 1);
        assert_eq!(store.pending_ops_len(), 0);

        // Second incremental edit: update id1, delete id2, add id3.
        assert!(store.update_note(id1, "Revised note", 1_700_100_020));
        assert!(store.remove(id2, 1_700_100_021).is_some());
        let id3 = store.add(Annotation::new(
            0,
            AnnotationKind::StickyNote,
            Rgba::AMBER_NOTE,
            Rect::new(400.0, 500.0, 420.0, 520.0),
            "Linus",
            1_700_100_022,
            "Ship it",
        ));

        let rev2_bytes = store.append_incremental_update(&rev1_bytes);
        // Both original PDF and rev1 bytes are completely untouched!
        assert_eq!(&rev2_bytes[..orig_len], original_pdf.as_slice());
        assert_eq!(&rev2_bytes[..rev1_bytes.len()], rev1_bytes.as_slice());
        assert_eq!(store.revision_number(), 2);

        // Reload from rev2_bytes and verify exact state reconstruction.
        let loaded = AnnotationStore::load_from_pdf_bytes(&rev2_bytes).expect("loads cleanly");
        assert_eq!(loaded.revision_number(), 2);
        assert_eq!(loaded.len(), 2);
        assert!(loaded.get(id2).is_none());
        let a1 = loaded.get(id1).unwrap();
        assert_eq!(a1.author, "Ada | Lovelace");
        assert_eq!(a1.note, "Revised note");
        assert_eq!(a1.quads.len(), 1);
        let a3 = loaded.get(id3).unwrap();
        assert_eq!(a3.kind, AnnotationKind::StickyNote);
        assert_eq!(a3.note, "Ship it");

        // Verify the base PDF still parses cleanly with hayro after incremental updates.
        let parsed = hayro::hayro_syntax::Pdf::new(rev2_bytes.clone());
        assert!(parsed.is_ok(), "hayro still parses PDF with appended annotation blocks");

        // Verify corruption detection.
        let mut corrupted = rev2_bytes;
        let idx = find_subslice(&corrupted, b"Ship it").unwrap();
        corrupted[idx] = b'X';
        let err = AnnotationStore::load_from_pdf_bytes(&corrupted).unwrap_err();
        assert!(matches!(err, AnnotCodecError::ChecksumMismatch { .. }));
    }

    #[test]
    fn snapshot_compaction_and_empty_delta_noop() {
        let base = b"%PDF-1.4\n1 0 obj <<>> endobj\n%%EOF\n";
        let mut store = AnnotationStore::new();
        // No pending ops -> returned bytes equal input exactly.
        assert_eq!(store.append_incremental_update(base), base);

        let a = store.add(Annotation::new(
            0,
            AnnotationKind::Strikeout,
            Rgba::RED_STRIKEOUT,
            Rect::new(10.0, 10.0, 80.0, 22.0),
            "Reviewer",
            42,
            "Remove this",
        ));
        let b = store.add(Annotation::new(
            3,
            AnnotationKind::Underline,
            Rgba::BLUE_UNDERLINE,
            Rect::new(15.0, 30.0, 95.0, 42.0),
            "Reviewer",
            43,
            "Keep this",
        ));
        assert!(store.remove(a, 44).is_some());

        let compacted = store.append_snapshot_update(base);
        assert_eq!(&compacted[..base.len()], base);
        let reloaded = AnnotationStore::load_from_pdf_bytes(&compacted).unwrap();
        assert_eq!(reloaded.len(), 1);
        assert!(reloaded.get(a).is_none());
        assert_eq!(reloaded.get(b).unwrap().note, "Keep this");
    }
}
