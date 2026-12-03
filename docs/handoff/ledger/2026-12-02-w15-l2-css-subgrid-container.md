# Wave 15, Lane 2 — CSS Container Queries, Cascade Layers & Subgrid

- **Branch**: `next-wave/w15-l2-css-subgrid-container`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Scope**: `crates/sex-html/`

## Summary of Changes

1. **CSS Containment Level 3 `@container` Queries & Units (`crates/sex-html/src/container_queries.rs`)**:
   - `#![no_std]` + `alloc` parser and evaluator (`ContainerQuery`, `ContainerContext`, `ContainerType::{Size, InlineSize, Normal}`, `WritingMode`).
   - Named and unnamed ancestor container lookup respecting containment eligibility (e.g. `Normal` satisfies `style()` queries, `InlineSize` satisfies inline-axis size queries, `Size` satisfies block-axis/aspect-ratio/orientation queries).
   - Range syntax (`(width >= 400px)`, `(300px <= inline-size <= 800px)`, `(800px >= width > 300px)`, `(24em <= inline-size)`), legacy `min-`/`max-` colon syntax, `aspect-ratio`, `orientation`, and boolean combinators (`and`, `or`, `not`).
   - Style queries (`style(--theme: dark)`, `style(--flag)`, `style(not (...))`, compound `and`/`or`).
   - Container-query length units (`cqw`, `cqh`, `cqi`, `cqb`, `cqmin`, `cqmax`) with writing-mode awareness and viewport fallback.

2. **CSS Cascade Level 5 `@layer` Registry & CSS Grid Level 2 Subgrid (`crates/sex-html/src/cascade_layers.rs`)**:
   - `LayerTree`: supports dotted nested layers (`base.reset`), anonymous layers (`@layer { ... }`), early forward declarations (`@layer reset, theme, utilities;`), post-order sub-layer ordering (nested sub-layers precede parent direct rules), normal cascade precedence (later layer wins, unlayered beats all layers), and `!important` reversal (earlier layer wins, all layers beat unlayered).
   - `SubgridTrackResolver`: parses `subgrid` line-name templates (including `repeat(N, [...])`), slices parent tracks & named line lists while merging local subgrid line names, inherits or overrides parent gaps, and propagates subgrid item intrinsic contributions + subgrid margin/border/padding back to parent tracks (clamping out-of-bounds items to the subgrid's explicit tracks).

3. **Exports (`crates/sex-html/src/lib.rs`)**:
   - Exported `pub mod container_queries;` and `pub mod cascade_layers;` along with public re-exports.

## Verification

Command: `cargo test --locked -p sex-html`
- **Unit tests (`src/lib.rs`)**: `47 passed; 0 failed` (7 new `container_queries::tests`, 7 new `cascade_layers::tests`, 33 existing)
- **Integration tests (11 suites)**: `64 passed; 0 failed`
- **Total**: **111 passed; 0 failed; 0 ignored** (0 new compiler warnings in `sex-html`).
