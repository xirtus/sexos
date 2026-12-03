# Wave 20, Lane 3 — HTML Shadow DOM v1, Custom Elements & W3C Event Dispatch

- **Branch**: `next-wave/w20-l3-html-shadow-dom`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Scope**: `crates/sex-html/`

## Summary of Changes

1. **Shadow DOM v1, Slot Distribution, CSS Scoping & Custom Elements (`crates/sex-html/src/shadow_dom.rs`)**:
   - `#![no_std]` + `alloc` Shadow DOM v1 manager (`ShadowDom`, `ShadowRoot`, `ShadowRootMode::{Open, Closed}`, `ShadowRootInit`, `SlotAssignmentMode::{Named, Manual}`).
   - Host validation (`is_valid_shadow_host_tag`: autonomous custom elements + WHATWG built-in hosts), duplicate-attach guard, `disabled_features: ["shadow"]` enforcement, and `Open` vs `Closed` encapsulation (`public_shadow_root` / `assigned_slot_public` vs internal engine accessors).
   - `SlotAssignment`: named `<slot name="...">` and default `<slot>` distribution (first matching slot in tree order wins), fallback content resolution when unassigned, nested slot-to-slot re-slotting, and manual slot assignment.
   - Composed render tree flattening (`flatten_composed_tree`, `flatten_composed_tree_detailed`) skipping virtual `sx-shadow` containers and `<slot>` elements while substituting distributed light-DOM or fallback subtrees across nested shadow hosts.
   - CSS style-scope encapsulation (`ScopingSelector`, `parse_scoping_selector`, `can_style_match`) enforcing strict tree boundaries and `:host`, `:host(...)`, `:host-context(...)`, and top-level `::slotted(...)` rules.
   - `CustomElementsRegistry` & `CustomElementDef`: WHATWG Potential Custom Element Name validation (`is_valid_custom_element_name` requiring `-` and rejecting the 8 reserved hyphenated names) and FIFO lifecycle reaction queue (`Upgrade`, `Connected`, `Disconnected`, `AttributeChanged`, `Adopted`) supporting modern Web Components such as `<ytd-app>`.

2. **W3C DOM Event Dispatch (`crates/sex-html/src/event_dispatch.rs`)**:
   - `#![no_std]` + `alloc` event model (`DomEvent`, `EventPhase::{None, Capturing, AtTarget, Bubbling}`, `ListenerOptions`, `EventDispatcher`).
   - `build_propagation_path` across light DOM, `<slot>` projections, and shadow roots, respecting `composed: true/false` boundary stopping.
   - `retarget` implementing WHATWG DOM §2.9 shadow-boundary retargeting (including nested shadow roots) and `composed_path_for_listener` hiding `Closed` shadow trees from external listeners.
   - Three-phase execution (`Capturing` -> `AtTarget` -> `Bubbling`) honoring `stop_propagation()`, `stop_immediate_propagation()`, `prevent_default()`, `once`, and `passive` listener semantics.

3. **Exports (`crates/sex-html/src/lib.rs`)**:
   - Exported `pub mod shadow_dom;` and `pub mod event_dispatch;` along with public re-exports.

## Verification

Command: `cargo test --locked -p sex-html`
- **Unit tests (`src/lib.rs`)**: `60 passed; 0 failed` (7 new `shadow_dom::tests`, 6 new `event_dispatch::tests`, 47 existing)
- **Integration tests (11 suites)**: `64 passed; 0 failed`
- **Total**: **124 passed; 0 failed; 0 ignored** (0 new compiler warnings in `sex-html`).
