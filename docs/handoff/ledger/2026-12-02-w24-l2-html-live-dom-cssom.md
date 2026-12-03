# Wave 24, Lane 2 — Live DOM `MutationObserver`, `DomRange`/`DomSelection` & CSS Animations Timeline

- **Branch**: `next-wave/w24-l2-html-live-dom-cssom`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Scope**: `crates/sex-html/`

## Summary of Changes

1. **W3C `MutationObserver`, `DomRange` & `DomSelection` (`crates/sex-html/src/mutation_range.rs`)**:
   - `#![no_std]` + `alloc` implementation of W3C `MutationObserver`, `MutationObserverInit`, `MutationRecord`, and `MutationObserverHub`.
   - Supports `MutationType::{ChildList, Attributes, CharacterData}`, `subtree`, `attribute_filter`, `attribute_old_value`, `character_data_old_value`, per-observer ancestor/descendant deduplication, synchronous `take_records()`, `disconnect()`, and deterministic registration-order microtask flushing (`flush_microtasks()`).
   - W3C `DomRange` (`set_start`, `set_end`, `collapse`, `compare_boundary_points`, `common_ancestor_container`, `extract_text`, `delete_contents`) with UTF-8 char-indexed `Text` offsets and multi-node tree-order boundary comparison/deletion.
   - W3C `DomSelection` (`set_base_and_extent`, `add_range`, `collapse`, `extend`, `selected_text`, `delete_from_document`) with direction-aware `anchor`/`focus` tracking and automatic backward multi-node selection normalization.

2. **CSS Transitions & `@keyframes` Animation Timeline (`crates/sex-html/src/css_animations.rs`)**:
   - `#![no_std]` + `alloc` `AnimationTimeline`, `KeyframeTrack`, `KeyframeAnimation`, and `CssTransition`.
   - Implements `TimingFunction::{Linear, Ease, EaseIn, EaseOut, EaseInOut, CubicBezier, Steps}` (Newton-Raphson + bisection solver), `FillMode::{None, Forwards, Backwards, Both}`, `PlaybackDirection::{Normal, Reverse, Alternate, AlternateReverse}`, `IterationCount::{Finite, Infinite}`, pause/resume, and mid-flight transition retargeting.
   - Interpolates `AnimatedValue::{Scalar, Color(Rgba), Transform(Transform2d)}` (with 4x4 matrix composition) at timestamp `t_ms` and emits per-node and global `DirtyFlags::{Style, Layout, Paint, CompositeOnly}` invalidation bitmasks (`transform`/`opacity` stay strictly `CompositeOnly`).

3. **Exports (`crates/sex-html/src/lib.rs`)**:
   - Exported `pub mod mutation_range;` and `pub mod css_animations;` along with crate-root re-exports for the new live DOM and animation timeline types.

## Verification

Command: `cargo test --locked -p sex-html`
- **Unit tests (`src/lib.rs`)**: `70 passed; 0 failed` (5 new `mutation_range::tests`, 5 new `css_animations::tests`, 60 existing)
- **Integration tests (11 suites)**: `64 passed; 0 failed`
- **Total**: **134 passed; 0 failed; 0 ignored** (0 new warnings).
