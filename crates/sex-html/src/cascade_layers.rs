// SPDX-License-Identifier: GPL-3.0-only
//! CSS Cascade Level 5 `@layer` order registry and CSS Grid Level 2 Subgrid track inheritance.
//!
//! `#![no_std]` + `alloc` implementation providing:
//! - [`LayerTree`]: hierarchical `@layer` registry supporting dotted nested layers
//!   (`base.reset`), anonymous layers (`@layer { ... }`), early forward declarations
//!   (`@layer reset, theme, utilities;`), normal cascade precedence (later layer wins,
//!   unlayered beats all layers), and `!important` reversal (earlier layer wins, all
//!   layers beat unlayered).
//! - [`SubgridTrackResolver`]: resolves `grid-template-columns: subgrid` /
//!   `grid-template-rows: subgrid` by slicing parent track sizes & named line lists,
//!   merging local subgrid line names, and propagating subgrid item intrinsic
//!   contributions (plus subgrid margin/border/padding) back to parent tracks.

use crate::grid::{layout_grid, GridContainer, GridItem, GridPlacement, TrackSize};
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

#[inline]
fn f32_max(a: f32, b: f32) -> f32 {
    if a > b {
        a
    } else if b.is_nan() {
        a
    } else {
        b
    }
}

// ===========================================================================
// 1. CSS Cascade Level 5 `@layer` Order Registry (`LayerTree`)
// ===========================================================================

/// Opaque handle to a registered `@layer` inside a [`LayerTree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LayerId(pub usize);

/// Selector specificity tuple `(id, class/attr/pseudo-class, type/pseudo-element)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Specificity(pub u32, pub u32, pub u32);

/// Metadata for a single CSS declaration participating in the layer-aware cascade.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CascadeEntry<T> {
    /// Owning `@layer`, or `None` for unlayered declarations.
    pub layer: Option<LayerId>,
    /// Whether the declaration carries `!important`.
    pub important: bool,
    /// Selector specificity.
    pub specificity: Specificity,
    /// Monotonic document/stylesheet source order (higher = later).
    pub source_order: usize,
    /// Associated CSS value payload.
    pub value: T,
}

#[derive(Clone, Debug)]
struct LayerNode {
    /// Local segment name, or `None` for an anonymous `@layer { ... }`.
    name: Option<String>,
    /// Fully qualified dotted name (if all ancestors and self are named).
    full_name: Option<String>,
    /// Child sub-layers in declaration order.
    children: Vec<LayerId>,
}

/// CSS Cascade Level 5 `@layer` hierarchy and precedence resolver.
#[derive(Clone, Debug, Default)]
pub struct LayerTree {
    nodes: Vec<LayerNode>,
    root_children: Vec<LayerId>,
}

impl LayerTree {
    /// Creates an empty layer registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Declares (or looks up an existing) named layer path, supporting dotted nesting
    /// such as `"base.reset"` or `"framework.components.button"`.
    ///
    /// Re-declaring an already-registered layer name preserves its original order and
    /// returns the existing [`LayerId`].
    pub fn declare(&mut self, name: &str) -> Option<LayerId> {
        self.declare_in(None, name)
    }

    /// Declares a named (possibly dotted) layer nested under `parent` (`None` = root).
    pub fn declare_in(&mut self, parent: Option<LayerId>, name: &str) -> Option<LayerId> {
        let mut current = parent;
        let mut declared_any = false;
        for raw_seg in name.split('.') {
            let seg = raw_seg.trim();
            if seg.is_empty() {
                return None;
            }
            declared_any = true;
            if let Some(existing) = self.find_child(current, seg) {
                current = Some(existing);
            } else {
                let full_name = match current {
                    None => Some(seg.to_string()),
                    Some(pid) => self.nodes[pid.0]
                        .full_name
                        .as_ref()
                        .map(|prefix| {
                            let mut s = String::with_capacity(prefix.len() + 1 + seg.len());
                            s.push_str(prefix);
                            s.push('.');
                            s.push_str(seg);
                            s
                        }),
                };
                let id = LayerId(self.nodes.len());
                self.nodes.push(LayerNode {
                    name: Some(seg.to_string()),
                    full_name,
                    children: Vec::new(),
                });
                self.attach_child(current, id);
                current = Some(id);
            }
        }
        if declared_any { current } else { None }
    }

    /// Declares a fresh anonymous `@layer { ... }` under `parent` (`None` = root).
    ///
    /// Every call creates a distinct layer in declaration order.
    pub fn declare_anonymous(&mut self, parent: Option<LayerId>) -> LayerId {
        let id = LayerId(self.nodes.len());
        self.nodes.push(LayerNode {
            name: None,
            full_name: None,
            children: Vec::new(),
        });
        self.attach_child(parent, id);
        id
    }

    /// Parses and registers a CSS `@layer` statement or block header under `parent`.
    ///
    /// Examples:
    /// - `"@layer reset, theme, utilities;"` -> registers all three in order.
    /// - `"@layer base.reset { ..."` -> registers `base` then `base.reset`, returns `[base.reset]`.
    /// - `"@layer {"` or `"@layer"` -> registers a new anonymous layer.
    pub fn register_at_layer(&mut self, parent: Option<LayerId>, input: &str) -> Vec<LayerId> {
        let mut s = input.trim();
        if let Some(rest) = strip_prefix_ci(s, "@layer") {
            s = rest.trim();
        }
        if let Some(idx) = s.find('{') {
            s = s[..idx].trim();
        }
        if let Some(stripped) = s.strip_suffix(';') {
            s = stripped.trim();
        }
        if s.is_empty() {
            return vec![self.declare_anonymous(parent)];
        }
        let mut ids = Vec::new();
        for part in s.split(',') {
            let name = part.trim();
            if !name.is_empty() {
                if let Some(id) = self.declare_in(parent, name) {
                    ids.push(id);
                }
            }
        }
        ids
    }

    /// Looks up a previously declared dotted layer name (e.g. `"base.reset"`).
    pub fn lookup(&self, dotted_name: &str) -> Option<LayerId> {
        let mut current = None;
        let mut found = false;
        for raw_seg in dotted_name.split('.') {
            let seg = raw_seg.trim();
            if seg.is_empty() {
                return None;
            }
            found = true;
            current = Some(self.find_child(current, seg)?);
        }
        if found { current } else { None }
    }

    /// Returns the full dotted name of a layer, or `None` if it (or an ancestor) is anonymous.
    pub fn full_name(&self, id: LayerId) -> Option<&str> {
        self.nodes.get(id.0).and_then(|n| n.full_name.as_deref())
    }

    /// Returns all registered layers in ascending normal-cascade priority order
    /// (lowest priority first, highest priority last).
    ///
    /// Per CSS Cascade Level 5, nested sub-layers precede direct rules of their parent
    /// layer, so this is a post-order depth-first traversal of the layer tree.
    pub fn ordered_layers(&self) -> Vec<LayerId> {
        let mut out = Vec::with_capacity(self.nodes.len());
        for &child in &self.root_children {
            self.collect_post_order(child, &mut out);
        }
        out
    }

    /// Computes the normal-cascade rank of `layer` (`None` = unlayered = `usize::MAX`).
    ///
    /// Higher rank means higher precedence for normal declarations, and lower precedence
    /// for `!important` declarations.
    pub fn normal_rank(&self, layer: Option<LayerId>) -> usize {
        let Some(target) = layer else {
            return usize::MAX;
        };
        let order = self.ordered_layers();
        order
            .iter()
            .position(|&id| id == target)
            .unwrap_or(usize::MAX)
    }

    /// Compares two declarations according to CSS Cascade Level 5 author precedence:
    ///
    /// 1. `!important` always beats normal declarations.
    /// 2. For normal declarations: later layers beat earlier layers, and unlayered beats
    ///    all layers.
    /// 3. For `!important` declarations: reversed — earlier layers beat later layers, and
    ///    all layers beat unlayered.
    /// 4. Within the same layer & importance: higher [`Specificity`] wins.
    /// 5. Ties break by later `source_order`.
    pub fn compare_entries<T>(&self, a: &CascadeEntry<T>, b: &CascadeEntry<T>) -> Ordering {
        match a.important.cmp(&b.important) {
            Ordering::Equal => {}
            ord => return ord,
        }

        let rank_a = self.normal_rank(a.layer);
        let rank_b = self.normal_rank(b.layer);
        let layer_ord = if a.important {
            // Reversed for !important: lower normal_rank wins (and unlayered usize::MAX loses).
            rank_b.cmp(&rank_a)
        } else {
            // Normal: higher normal_rank wins (and unlayered usize::MAX beats all layers).
            rank_a.cmp(&rank_b)
        };
        if layer_ord != Ordering::Equal {
            return layer_ord;
        }

        match a.specificity.cmp(&b.specificity) {
            Ordering::Equal => a.source_order.cmp(&b.source_order),
            ord => ord,
        }
    }

    /// Resolves the winning declaration from a slice of candidate [`CascadeEntry`] items.
    pub fn resolve_winner<'a, T>(
        &self,
        entries: &'a [CascadeEntry<T>],
    ) -> Option<&'a CascadeEntry<T>> {
        let mut best: Option<&'a CascadeEntry<T>> = None;
        for entry in entries {
            best = match best {
                None => Some(entry),
                Some(cur) => {
                    if self.compare_entries(entry, cur) == Ordering::Greater {
                        Some(entry)
                    } else {
                        Some(cur)
                    }
                }
            };
        }
        best
    }

    fn find_child(&self, parent: Option<LayerId>, seg: &str) -> Option<LayerId> {
        let children = match parent {
            None => &self.root_children,
            Some(pid) => &self.nodes[pid.0].children,
        };
        children
            .iter()
            .copied()
            .find(|&cid| self.nodes[cid.0].name.as_deref() == Some(seg))
    }

    fn attach_child(&mut self, parent: Option<LayerId>, child: LayerId) {
        match parent {
            None => self.root_children.push(child),
            Some(pid) => self.nodes[pid.0].children.push(child),
        }
    }

    fn collect_post_order(&self, id: LayerId, out: &mut Vec<LayerId>) {
        for &child in &self.nodes[id.0].children {
            self.collect_post_order(child, out);
        }
        out.push(id);
    }
}

// ===========================================================================
// 2. CSS Grid Level 2 Subgrid Track Inheritance (`SubgridTrackResolver`)
// ===========================================================================

/// Which grid axis is configured as a subgrid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubgridAxis {
    Columns,
    Rows,
}

/// Parsed `grid-template-columns: subgrid ...` / `grid-template-rows: subgrid ...` template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubgridTemplate {
    /// Local line names declared on the subgrid (`subgrid [a b] [] [c]`), one `Vec<String>`
    /// per line starting at line 1 of the subgrid.
    pub local_line_names: Vec<Vec<String>>,
}

/// Parses a CSS `subgrid` track template value, e.g.:
/// - `"subgrid"`
/// - `"subgrid [header-start] [content-start main] [content-end]"`
/// - `"subgrid repeat(2, [col]) [end]"`
///
/// Returns `None` if the value does not begin with `subgrid`.
pub fn parse_subgrid_template(input: &str) -> Option<SubgridTemplate> {
    let trimmed = input.trim();
    let rest = strip_prefix_ci(trimmed, "subgrid")?;
    if !rest.is_empty() && !rest.as_bytes()[0].is_ascii_whitespace() {
        return None;
    }
    let local_line_names = parse_line_name_list(rest.trim());
    Some(SubgridTemplate { local_line_names })
}

/// Parent grid track definitions, resolved sizes, named lines, and gap along one axis.
#[derive(Clone, Debug, PartialEq)]
pub struct ParentGridAxis {
    /// Parent track sizing functions (`len == N`).
    pub tracks: Vec<TrackSize>,
    /// Parent resolved track sizes in CSS pixels (`len == N`).
    pub resolved_sizes: Vec<f32>,
    /// Named grid lines on the parent (`len == N + 1`; missing trailing entries treated as empty).
    pub line_names: Vec<Vec<String>>,
    /// Gap between adjacent parent tracks in CSS pixels.
    pub gap: f32,
}

/// Placement and box-edge spacing of a subgrid container within its parent grid along one axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SubgridPlacement {
    /// 0-based start track index in the parent grid.
    pub start_track: usize,
    /// Number of parent tracks spanned by this subgrid (`>= 1`).
    pub span: usize,
    /// Subgrid container's start-side margin + border + padding (contributes to first spanned track).
    pub start_mbp: f32,
    /// Subgrid container's end-side margin + border + padding (contributes to last spanned track).
    pub end_mbp: f32,
}

impl SubgridPlacement {
    /// Creates a subgrid placement spanning `span` tracks starting at 0-based `start_track`
    /// with zero margin/border/padding.
    pub const fn new(start_track: usize, span: usize) -> Self {
        Self {
            start_track,
            span: if span == 0 { 1 } else { span },
            start_mbp: 0.0,
            end_mbp: 0.0,
        }
    }

    /// Sets the start and end margin+border+padding of the subgrid container.
    pub const fn with_mbp(mut self, start_mbp: f32, end_mbp: f32) -> Self {
        self.start_mbp = start_mbp;
        self.end_mbp = end_mbp;
        self
    }
}

/// Intrinsic size contribution of an item placed inside a subgrid along the subgridded axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SubgridItemContribution {
    /// 0-based local track index inside the subgrid.
    pub start_track: usize,
    /// Number of local subgrid tracks spanned (`>= 1`).
    pub span: usize,
    /// Minimum intrinsic size contribution in CSS pixels.
    pub min_size: f32,
    /// Maximum intrinsic size contribution in CSS pixels.
    pub max_size: f32,
}

/// Resolved track slice, local positions, and merged named lines inherited by a subgrid.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedSubgridAxis {
    /// Sliced parent track definitions.
    pub tracks: Vec<TrackSize>,
    /// Sliced parent resolved pixel sizes.
    pub resolved_sizes: Vec<f32>,
    /// Local track start offsets (starting at `0.0`), accounting for `gap`.
    pub positions: Vec<f32>,
    /// Merged named line lists (`len == tracks.len() + 1`): parent line names combined
    /// with any local subgrid line names.
    pub line_names: Vec<Vec<String>>,
    /// Effective gap used inside the subgrid (inherited from parent unless overridden).
    pub gap: f32,
}

impl ResolvedSubgridAxis {
    /// Returns the first 1-based CSS grid line index matching `name`, if any.
    pub fn line_index_by_name(&self, name: &str) -> Option<usize> {
        self.line_names
            .iter()
            .position(|names| names.iter().any(|n| n == name))
            .map(|i| i + 1)
    }

    /// Returns all 1-based CSS grid line indices matching `name`.
    pub fn all_line_indices_by_name(&self, name: &str) -> Vec<usize> {
        self.line_names
            .iter()
            .enumerate()
            .filter_map(|(i, names)| {
                if names.iter().any(|n| n == name) {
                    Some(i + 1)
                } else {
                    None
                }
            })
            .collect()
    }
}

/// CSS Grid Level 2 Subgrid track inheritance and intrinsic contribution propagator.
pub struct SubgridTrackResolver;

impl SubgridTrackResolver {
    /// Slices the parent grid's tracks, resolved sizes, and named line lists for a subgrid
    /// at `placement`, merging any `local_line_names` declared on the subgrid.
    pub fn slice_parent_axis(
        parent: &ParentGridAxis,
        placement: &SubgridPlacement,
        local_line_names: &[Vec<String>],
        gap_override: Option<f32>,
    ) -> ResolvedSubgridAxis {
        let span = placement.span.max(1);
        let start = placement.start_track;
        let effective_gap = f32_max(gap_override.unwrap_or(parent.gap), 0.0);

        let mut tracks = Vec::with_capacity(span);
        let mut resolved_sizes = Vec::with_capacity(span);
        for offset in 0..span {
            let idx = start + offset;
            tracks.push(parent.tracks.get(idx).cloned().unwrap_or(TrackSize::Auto));
            resolved_sizes.push(parent.resolved_sizes.get(idx).copied().unwrap_or(0.0));
        }

        // Compute local positions starting at 0.0.
        let mut positions = Vec::with_capacity(span);
        let mut cursor = 0.0_f32;
        for (i, &sz) in resolved_sizes.iter().enumerate() {
            positions.push(cursor);
            cursor += sz;
            if i + 1 < span {
                cursor += effective_gap;
            }
        }

        // Slice parent line names for lines `start ..= start + span` (span + 1 lines)
        // and merge with local subgrid line names.
        let mut line_names = Vec::with_capacity(span + 1);
        for line_offset in 0..=span {
            let parent_line_idx = start + line_offset;
            let mut merged = parent
                .line_names
                .get(parent_line_idx)
                .cloned()
                .unwrap_or_default();
            if let Some(locals) = local_line_names.get(line_offset) {
                for name in locals {
                    if !merged.iter().any(|existing| existing == name) {
                        merged.push(name.clone());
                    }
                }
            }
            line_names.push(merged);
        }

        ResolvedSubgridAxis {
            tracks,
            resolved_sizes,
            positions,
            line_names,
            gap: effective_gap,
        }
    }

    /// Propagates subgrid item intrinsic contributions (plus the subgrid container's own
    /// start/end margin-border-padding) into the parent grid's per-track min/max intrinsic
    /// arrays (`parent_min` and `parent_max`).
    ///
    /// Per CSS Grid Level 2:
    /// - Subgrids have no implicit tracks: items outside `0..placement.span` are clamped
    ///   to the subgrid's explicit track range.
    /// - Items touching the first or last subgrid track carry the subgrid's `start_mbp` /
    ///   `end_mbp` into those parent tracks.
    /// - Multi-track spanning items subtract interior parent gaps and distribute any
    ///   remaining deficit evenly across the spanned parent tracks.
    pub fn propagate_intrinsic_contributions(
        parent_min: &mut [f32],
        parent_max: &mut [f32],
        parent_gap: f32,
        placement: &SubgridPlacement,
        items: &[SubgridItemContribution],
    ) {
        let track_count = parent_min.len().min(parent_max.len());
        if track_count == 0 || placement.start_track >= track_count {
            return;
        }
        let sub_span = placement.span.max(1).min(track_count - placement.start_track);
        let p_start = placement.start_track;
        let p_last = p_start + sub_span - 1;
        let gap = f32_max(parent_gap, 0.0);
        let start_mbp = f32_max(placement.start_mbp, 0.0);
        let end_mbp = f32_max(placement.end_mbp, 0.0);

        // Even an empty subgrid contributes its own MBP to its edge tracks.
        if sub_span == 1 {
            let total_mbp = start_mbp + end_mbp;
            parent_min[p_start] = f32_max(parent_min[p_start], total_mbp);
            parent_max[p_start] = f32_max(parent_max[p_start], total_mbp);
        } else {
            parent_min[p_start] = f32_max(parent_min[p_start], start_mbp);
            parent_max[p_start] = f32_max(parent_max[p_start], start_mbp);
            parent_min[p_last] = f32_max(parent_min[p_last], end_mbp);
            parent_max[p_last] = f32_max(parent_max[p_last], end_mbp);
        }

        // Pass 1: single-track subgrid items.
        for item in items {
            let local_start = item.start_track.min(sub_span - 1);
            let local_span = item.span.max(1).min(sub_span - local_start);
            if local_span != 1 {
                continue;
            }
            let extra = (if local_start == 0 { start_mbp } else { 0.0 })
                + (if local_start + 1 == sub_span { end_mbp } else { 0.0 });
            let p_idx = p_start + local_start;
            parent_min[p_idx] = f32_max(parent_min[p_idx], f32_max(item.min_size, 0.0) + extra);
            parent_max[p_idx] = f32_max(parent_max[p_idx], f32_max(item.max_size, 0.0) + extra);
        }

        // Pass 2: multi-track spanning subgrid items.
        for item in items {
            let local_start = item.start_track.min(sub_span - 1);
            let local_span = item.span.max(1).min(sub_span - local_start);
            if local_span <= 1 {
                continue;
            }
            let extra = (if local_start == 0 { start_mbp } else { 0.0 })
                + (if local_start + local_span == sub_span { end_mbp } else { 0.0 });
            let interior_gaps = ((local_span - 1) as f32) * gap;
            let p0 = p_start + local_start;
            let p1 = p0 + local_span;

            let need_min = f32_max(f32_max(item.min_size, 0.0) + extra - interior_gaps, 0.0);
            let cur_min: f32 = parent_min[p0..p1].iter().copied().sum();
            if need_min > cur_min {
                let share = (need_min - cur_min) / (local_span as f32);
                for slot in &mut parent_min[p0..p1] {
                    *slot += share;
                }
            }

            let need_max = f32_max(f32_max(item.max_size, 0.0) + extra - interior_gaps, 0.0);
            let cur_max: f32 = parent_max[p0..p1].iter().copied().sum();
            if need_max > cur_max {
                let share = (need_max - cur_max) / (local_span as f32);
                for slot in &mut parent_max[p0..p1] {
                    *slot += share;
                }
            }
        }
    }

    /// End-to-end helper: propagates `subgrid_items` into the parent axis, runs
    /// [`crate::grid::layout_grid`] on the parent tracks, and returns `(parent_resolved_sizes,
    /// ResolvedSubgridAxis)`.
    pub fn resolve_axis_with_parent(
        axis: SubgridAxis,
        parent_tracks: &[TrackSize],
        parent_line_names: &[Vec<String>],
        parent_available_px: f32,
        parent_gap: f32,
        placement: &SubgridPlacement,
        local_line_names: &[Vec<String>],
        gap_override: Option<f32>,
        subgrid_items: &[SubgridItemContribution],
    ) -> (Vec<f32>, ResolvedSubgridAxis) {
        let n = parent_tracks.len();
        let mut p_min = vec![0.0_f32; n];
        let mut p_max = vec![0.0_f32; n];
        Self::propagate_intrinsic_contributions(
            &mut p_min,
            &mut p_max,
            parent_gap,
            placement,
            subgrid_items,
        );

        // Synthesize virtual single-track items in the parent grid carrying the propagated
        // intrinsic contributions so `layout_grid` sizes `Auto` / `MinMax` tracks accurately.
        let mut virtual_items = Vec::new();
        for (i, &max_sz) in p_max.iter().enumerate() {
            let eff = f32_max(p_min[i], max_sz);
            if eff > 0.0 {
                let line_1based = (i as i32) + 1;
                let item = match axis {
                    SubgridAxis::Columns => GridItem {
                        id: i,
                        col: GridPlacement::line(line_1based),
                        row: GridPlacement::line(1),
                        min_width: p_min[i],
                        max_width: eff,
                        min_height: 0.0,
                        max_height: 0.0,
                    },
                    SubgridAxis::Rows => GridItem {
                        id: i,
                        col: GridPlacement::line(1),
                        row: GridPlacement::line(line_1based),
                        min_width: 0.0,
                        max_width: 0.0,
                        min_height: p_min[i],
                        max_height: eff,
                    },
                };
                virtual_items.push(item);
            }
        }

        let (container, avail_w, avail_h) = match axis {
            SubgridAxis::Columns => (
                GridContainer {
                    columns: parent_tracks.to_vec(),
                    rows: vec![TrackSize::Auto],
                    col_gap: parent_gap,
                    row_gap: 0.0,
                    ..GridContainer::default()
                },
                parent_available_px,
                None,
            ),
            SubgridAxis::Rows => (
                GridContainer {
                    columns: vec![TrackSize::Auto],
                    rows: parent_tracks.to_vec(),
                    col_gap: 0.0,
                    row_gap: parent_gap,
                    ..GridContainer::default()
                },
                0.0,
                Some(parent_available_px),
            ),
        };

        let layout = layout_grid(&container, &virtual_items, avail_w, avail_h);
        let parent_resolved: Vec<f32> = match axis {
            SubgridAxis::Columns => layout.cols.iter().map(|t| t.size).collect(),
            SubgridAxis::Rows => layout.rows.iter().map(|t| t.size).collect(),
        };

        let parent_axis = ParentGridAxis {
            tracks: parent_tracks.to_vec(),
            resolved_sizes: parent_resolved.clone(),
            line_names: parent_line_names.to_vec(),
            gap: parent_gap,
        };
        let subgrid_axis =
            Self::slice_parent_axis(&parent_axis, placement, local_line_names, gap_override);
        (parent_resolved, subgrid_axis)
    }
}

// ---------------------------------------------------------------------------
// Parsing helpers
// ---------------------------------------------------------------------------

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() {
        return None;
    }
    if s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes()) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

/// Parses a sequence of bracketed line-name lists and `repeat(N, [...])` groups
/// from a `subgrid` template tail.
fn parse_line_name_list(input: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'[' {
            if let Some(close_rel) = input[i + 1..].find(']') {
                let inner = &input[i + 1..i + 1 + close_rel];
                let names: Vec<String> = inner
                    .split_ascii_whitespace()
                    .map(String::from)
                    .collect();
                out.push(names);
                i = i + 1 + close_rel + 1;
                continue;
            } else {
                break;
            }
        }
        // Check for `repeat(count, [...])`
        if let Some(after) = strip_prefix_ci(&input[i..], "repeat(") {
            if let Some(close_rel) = find_matching_paren(after) {
                let inner = &after[..close_rel];
                if let Some(comma) = inner.find(',') {
                    if let Ok(count) = inner[..comma].trim().parse::<usize>() {
                        let pattern = parse_line_name_list(inner[comma + 1..].trim());
                        let capped = count.min(256);
                        for _ in 0..capped {
                            if out.len() >= 1024 {
                                break;
                            }
                            for line in &pattern {
                                if out.len() >= 1024 {
                                    break;
                                }
                                out.push(line.clone());
                            }
                        }
                    }
                }
                i += "repeat(".len() + close_rel + 1;
                continue;
            }
        }
        // Skip unrecognized token.
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
    }
    out
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let mut depth = 1usize;
    for (i, b) in s.bytes().enumerate() {
        if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_forward_declaration_nested_dotted_and_anonymous_order() {
        let mut tree = LayerTree::new();
        // Forward declaration fixes top-level order: reset < theme < utilities.
        let forward = tree.register_at_layer(None, "@layer reset, theme, utilities;");
        assert_eq!(forward.len(), 3);
        let reset = forward[0];
        let theme = forward[1];
        let utilities = forward[2];

        // Later nested sub-layers under `reset` and `theme`.
        let reset_base = tree.declare("reset.base").unwrap();
        let reset_forms = tree.declare("reset.forms").unwrap();
        let anon = tree.declare_anonymous(None);
        // Re-declaring `reset` returns original LayerId without moving it.
        assert_eq!(tree.declare("reset"), Some(reset));
        assert_eq!(tree.full_name(reset_base), Some("reset.base"));
        assert_eq!(tree.full_name(anon), None);

        // Post-order: reset.base < reset.forms < reset < theme < utilities < anon
        let ordered = tree.ordered_layers();
        assert_eq!(
            ordered,
            vec![reset_base, reset_forms, reset, theme, utilities, anon]
        );
    }

    #[test]
    fn layer_normal_vs_important_cascade_precedence() {
        let mut tree = LayerTree::new();
        let ids = tree.register_at_layer(None, "@layer base, components, utilities;");
        let base = ids[0];
        let utilities = ids[2];

        // 1. Normal declarations: later layer beats earlier layer even with lower specificity,
        //    and unlayered beats all layers.
        let normal_candidates = vec![
            CascadeEntry {
                layer: Some(base),
                important: false,
                specificity: Specificity(1, 0, 0), // #id in earliest layer
                source_order: 10,
                value: "base-id",
            },
            CascadeEntry {
                layer: Some(utilities),
                important: false,
                specificity: Specificity(0, 0, 1), // tag in later layer
                source_order: 1,
                value: "utilities-tag",
            },
        ];
        assert_eq!(
            tree.resolve_winner(&normal_candidates).unwrap().value,
            "utilities-tag"
        );

        let mut with_unlayered = normal_candidates.clone();
        with_unlayered.push(CascadeEntry {
            layer: None,
            important: false,
            specificity: Specificity(0, 0, 0),
            source_order: 0,
            value: "unlayered",
        });
        assert_eq!(
            tree.resolve_winner(&with_unlayered).unwrap().value,
            "unlayered"
        );

        // 2. `!important` declarations: REVERSED! Earlier layer beats later layer,
        //    and ALL layers beat unlayered `!important`.
        let important_candidates = vec![
            CascadeEntry {
                layer: None,
                important: true,
                specificity: Specificity(9, 9, 9),
                source_order: 99,
                value: "unlayered-important",
            },
            CascadeEntry {
                layer: Some(utilities),
                important: true,
                specificity: Specificity(1, 0, 0),
                source_order: 50,
                value: "utilities-important",
            },
            CascadeEntry {
                layer: Some(base),
                important: true,
                specificity: Specificity(0, 0, 1),
                source_order: 1,
                value: "base-important",
            },
        ];
        assert_eq!(
            tree.resolve_winner(&important_candidates).unwrap().value,
            "base-important"
        );
    }

    #[test]
    fn subgrid_track_slicing_and_named_line_inheritance() {
        let parent = ParentGridAxis {
            tracks: vec![
                TrackSize::Px(100.0),
                TrackSize::Px(200.0),
                TrackSize::Px(300.0),
                TrackSize::Px(150.0),
            ],
            resolved_sizes: vec![100.0, 200.0, 300.0, 150.0],
            line_names: vec![
                vec!["outer-start".into()],
                vec!["sidebar-end".into(), "main-start".into()],
                vec!["mid".into()],
                vec!["main-end".into()],
                vec!["outer-end".into()],
            ],
            gap: 12.0,
        };

        let tpl = parse_subgrid_template("subgrid [sub-a] [] [sub-c main-end]").unwrap();
        let placement = SubgridPlacement::new(1, 2); // spans parent tracks 1 and 2 (200px, 300px)

        let resolved = SubgridTrackResolver::slice_parent_axis(
            &parent,
            &placement,
            &tpl.local_line_names,
            None,
        );

        assert_eq!(resolved.resolved_sizes, vec![200.0, 300.0]);
        assert_eq!(resolved.positions, vec![0.0, 212.0]); // 200 + 12px inherited gap
        assert_eq!(resolved.gap, 12.0);
        // Line 1 merges parent line 1 ("sidebar-end", "main-start") + local "sub-a".
        assert_eq!(resolved.line_index_by_name("main-start"), Some(1));
        assert_eq!(resolved.line_index_by_name("sub-a"), Some(1));
        // Line 2 inherits parent line 2 ("mid").
        assert_eq!(resolved.line_index_by_name("mid"), Some(2));
        // Line 3 merges parent "main-end" + local "sub-c" without duplicating "main-end".
        assert_eq!(resolved.line_index_by_name("sub-c"), Some(3));
        assert_eq!(resolved.line_names[2], vec!["main-end", "sub-c"]);
    }

    #[test]
    fn subgrid_intrinsic_contribution_propagates_to_parent_auto_tracks() {
        // Parent has 3 columns: fixed 100px, Auto, Auto; gap 10px; available width 600px.
        let parent_tracks = vec![TrackSize::Px(100.0), TrackSize::Auto, TrackSize::Auto];
        let parent_lines = vec![
            vec!["c1".into()],
            vec!["c2".into()],
            vec!["c3".into()],
            vec!["c4".into()],
        ];
        // Subgrid spans parent columns 1..3 (the two Auto tracks) with 10px start MBP and 6px end MBP.
        let placement = SubgridPlacement::new(1, 2).with_mbp(10.0, 6.0);
        let items = vec![
            // Local track 0 (parent track 1): 120px + 10px start_mbp = 130px.
            SubgridItemContribution {
                start_track: 0,
                span: 1,
                min_size: 120.0,
                max_size: 120.0,
            },
            // Local track 1 (parent track 2): 80px + 6px end_mbp = 86px.
            SubgridItemContribution {
                start_track: 1,
                span: 1,
                min_size: 80.0,
                max_size: 80.0,
            },
            // Spanning item across both local tracks: 260px + 16px MBP - 10px gap = 266px needed.
            // Current sum is 130 + 86 = 216px -> deficit 50px -> +25px each -> 155px, 111px.
            SubgridItemContribution {
                start_track: 0,
                span: 2,
                min_size: 260.0,
                max_size: 260.0,
            },
        ];

        let (parent_sizes, subgrid) = SubgridTrackResolver::resolve_axis_with_parent(
            SubgridAxis::Columns,
            &parent_tracks,
            &parent_lines,
            600.0,
            10.0,
            &placement,
            &[],
            None,
            &items,
        );

        assert!((parent_sizes[0] - 100.0).abs() < 1e-3);
        assert!((parent_sizes[1] - 155.0).abs() < 1e-3);
        assert!((parent_sizes[2] - 111.0).abs() < 1e-3);
        assert_eq!(subgrid.resolved_sizes, vec![parent_sizes[1], parent_sizes[2]]);
        assert!((subgrid.positions[0] - 0.0).abs() < 1e-3);
        assert!((subgrid.positions[1] - 165.0).abs() < 1e-3); // 155 + 10px gap
    }

    #[test]
    fn subgrid_repeat_line_names_parser() {
        let tpl = parse_subgrid_template("subgrid repeat(2, [col-start] [col-end])").unwrap();
        assert_eq!(tpl.local_line_names.len(), 4);
        assert_eq!(tpl.local_line_names[0], vec!["col-start"]);
        assert_eq!(tpl.local_line_names[1], vec!["col-end"]);
        assert_eq!(tpl.local_line_names[2], vec!["col-start"]);
        assert_eq!(tpl.local_line_names[3], vec!["col-end"]);
        assert!(parse_subgrid_template("1fr 2fr").is_none());
    }

    #[test]
    fn nested_sublayer_precedes_parent_direct_rules_and_reverses_for_important() {
        let mut tree = LayerTree::new();
        let base = tree.declare("base").unwrap();
        let base_reset = tree.declare("base.reset").unwrap();

        let normal = vec![
            CascadeEntry {
                layer: Some(base_reset),
                important: false,
                specificity: Specificity(2, 0, 0),
                source_order: 20,
                value: "base.reset",
            },
            CascadeEntry {
                layer: Some(base),
                important: false,
                specificity: Specificity(0, 0, 1),
                source_order: 1,
                value: "base-direct",
            },
        ];
        // Direct rules in `base` beat nested `base.reset` for normal declarations.
        assert_eq!(tree.resolve_winner(&normal).unwrap().value, "base-direct");

        let important = vec![
            CascadeEntry {
                layer: Some(base_reset),
                important: true,
                specificity: Specificity(0, 0, 1),
                source_order: 1,
                value: "base.reset!imp",
            },
            CascadeEntry {
                layer: Some(base),
                important: true,
                specificity: Specificity(2, 0, 0),
                source_order: 20,
                value: "base-direct!imp",
            },
        ];
        // Reversed for !important: nested `base.reset` beats direct `base`.
        assert_eq!(
            tree.resolve_winner(&important).unwrap().value,
            "base.reset!imp"
        );
    }

    #[test]
    fn subgrid_rows_gap_override_and_clamped_out_of_bounds_items() {
        let parent_tracks = vec![TrackSize::Auto, TrackSize::Auto];
        let placement = SubgridPlacement::new(0, 2);
        // Item placed at local track 5 (out of bounds for 2-track subgrid) clamps to last track (1).
        let items = vec![
            SubgridItemContribution {
                start_track: 0,
                span: 1,
                min_size: 40.0,
                max_size: 40.0,
            },
            SubgridItemContribution {
                start_track: 5,
                span: 3,
                min_size: 75.0,
                max_size: 75.0,
            },
        ];

        let (parent_rows, subgrid) = SubgridTrackResolver::resolve_axis_with_parent(
            SubgridAxis::Rows,
            &parent_tracks,
            &[],
            300.0,
            8.0,
            &placement,
            &[],
            Some(20.0), // subgrid overrides gap to 20px
            &items,
        );

        assert!((parent_rows[0] - 40.0).abs() < 1e-3);
        assert!((parent_rows[1] - 75.0).abs() < 1e-3);
        assert_eq!(subgrid.gap, 20.0);
        assert!((subgrid.positions[0] - 0.0).abs() < 1e-3);
        assert!((subgrid.positions[1] - 60.0).abs() < 1e-3); // 40 + 20px overridden gap
    }
}
