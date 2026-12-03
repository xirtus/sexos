# Wave 31 Lane 9 — `sex-html` WPT HTML & CSS Conformance Suite

- **Date:** 2026-12-03
- **Lane:** W31-L9
- **Branch:** `next-wave/w31-l9-wpt-html-css`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l9-kvm-scoreboard`

## Summary

Added a 16-test WPT-style HTML & CSS integration conformance suite in `crates/sex-html/tests/wpt_html_css_conformance.rs` exercising `sex-html`'s real public crate APIs across modern web application workloads without modifying `crates/sex-html/src/lib.rs` or any other source file.

## Conformance Coverage Matrix

| Conformance Area | Modules Exercised | Integration Tests |
|---|---|---|
| HTML5 Parsing, DOM Queries & WHATWG URL | `parse`, `dom`, `css`, `url` | `wpt_html_parsing_void_elements_entities_and_serialization`, `wpt_dom_query_selector_combinators_pseudos_and_live_mutations`, `wpt_whatwg_url_resolution_and_fragment_handling` |
| CSS Cascade Layers & Container Queries | `cascade_layers`, `container_queries`, `style`, `layout` | `wpt_css_cascade_layers_priority_nesting_and_important_reversal`, `wpt_css_container_queries_inline_size_breakpoints_and_units`, `wpt_css_cascade_computed_styles_custom_properties_and_layout` |
| CSS Grid & Subgrid | `grid`, `cascade_layers` (`SubgridTrackResolver`), `style` (`repeat(auto-fill)`) | `wpt_css_grid_fr_minmax_repeat_and_dense_auto_placement`, `wpt_css_subgrid_parent_track_slicing_line_names_and_intrinsic_propagation` |
| Shadow DOM & W3C Event Dispatch | `shadow_dom`, `event_dispatch` | `wpt_shadow_dom_open_closed_encapsulation_and_slot_projection`, `wpt_shadow_dom_scoping_selectors_and_custom_elements_lifecycle`, `wpt_w3c_event_dispatch_capture_target_bubble_stop_and_shadow_retargeting` |
| MutationObserver & DOM Range / Selection | `mutation_range` | `wpt_mutation_observer_subtree_attributes_childlist_and_microtask_delivery`, `wpt_dom_range_extraction_boundary_comparison_deletion_and_selection` |
| CSS Animations / Transitions & A11y Tree | `css_animations`, `a11y_tree`, `aria_roles` | `wpt_css_keyframes_animations_and_transitions_cubic_bezier_interpolation`, `wpt_a11y_tree_aria_roles_accessible_name_and_description`, `wpt_a11y_focus_walker_tabindex_order_and_live_region_announcements` |

## Verification

Command:
```bash
cargo test -p sex-html --test wpt_html_css_conformance
```

Result:
- **Warnings (`sex-html` / `wpt_html_css_conformance`):** 0
- **Tests:** 16 passed, 0 failed, 0 ignored (0.01s)

## Files Touched

- `crates/sex-html/tests/wpt_html_css_conformance.rs` (created)
- `docs/handoff/ledger/2026-12-03-w31-l9-wpt-html-css.md` (created)
