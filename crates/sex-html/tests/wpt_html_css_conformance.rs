// SPDX-License-Identifier: GPL-3.0-only
//! Hand-written HTML and CSS conformance cases for `sex-html`, modelled on Web Platform
//! Tests (not the upstream WPT suite; no pass-rate figure is claimed).
//!
//! Exercises `sex-html`'s real public APIs across modern web application workloads:
//! 1. HTML5 parsing, void elements, entity decoding, DOM queries, & WHATWG URL resolution.
//! 2. CSS Cascade Level 5 `@layer` priority / `!important` reversal & Containment Level 3 `@container`.
//! 3. CSS Grid (`fr`, `minmax()`, `repeat()`, `repeat(auto-fill)`), dense auto-placement, & Subgrid.
//! 4. Shadow DOM encapsulation (`open`/`closed`, `<slot>`, `:host`/`::slotted`, Custom Elements) & W3C Event Dispatch.
//! 5. `MutationObserver` subtree/attribute/childList microtask delivery & `DomRange` / `DomSelection`.
//! 6. CSS `@keyframes` Animations & Transitions cubic-bezier interpolation & Accessibility Tree (`a11y_tree`).

use std::cell::RefCell;
use std::cmp::Ordering;
use std::rc::Rc;

use sex_html::{
    a11y_tree::{
        compute_accessible_description, compute_accessible_name, A11yTree, FocusWalker,
        LiveRegionDiff,
    },
    aria_roles::{resolve_role_in_dom, AriaLive, AriaRole},
    cascade_layers::{
        parse_subgrid_template, CascadeEntry, LayerTree, Specificity, SubgridAxis,
        SubgridItemContribution, SubgridPlacement, SubgridTrackResolver,
    },
    container_queries::{
        ContainerContext, ContainerQuery, ContainerType, ContainerUnit, WritingMode,
    },
    css,
    css_animations::{
        classify_property_dirty_flags, AnimatedValue, AnimationTimeline, DirtyFlags, FillMode,
        IterationCount, Keyframe, KeyframeTrack, PlaybackDirection, Rgba, TimingFunction,
        Transform2d,
    },
    dom::{Dom, Kind, NodeId},
    event_dispatch::{
        build_propagation_path, composed_path_for_listener, retarget, DomEvent, EventDispatcher,
        EventPhase, ListenerOptions,
    },
    grid::{
        layout_grid, parse_track_list, AutoFlow, GridContainer, GridItem, GridPlacement, TrackSize,
    },
    image_sources,
    layout::{render, FontKey, Host, Item},
    mutation_range::{
        compare_points, BoundaryCompare, BoundaryPoint, DomRange, DomSelection,
        MutationObserverHub, MutationObserverInit, MutationType,
    },
    parse,
    shadow_dom::{
        can_style_match, flatten_composed_tree, is_valid_custom_element_name,
        parse_scoping_selector, CustomElementDef, CustomElementState, CustomElementsRegistry,
        LifecycleReaction, ShadowDom, ShadowError, ShadowRootMode,
    },
    style::{Display, Len, Track},
    styles, stylesheet_links, url,
};

struct FixedMetricsHost;

impl Host for FixedMetricsHost {
    fn text_width(&self, text: &str, font: FontKey) -> i32 {
        (text.chars().count() as i32) * (font.size / 2).max(1)
    }

    fn metrics(&self, font: FontKey) -> (i32, i32) {
        let ascent = (font.size * 4) / 5;
        let descent = font.size - ascent;
        (ascent.max(1), descent.max(1))
    }

    fn image_size(&self, _src: &str) -> Option<(i32, i32)> {
        Some((120, 80))
    }
}

fn find_by_id(dom: &Dom, id: &str) -> NodeId {
    dom.by_id(Dom::ROOT, id)
        .unwrap_or_else(|| panic!("expected element with id='{id}'"))
}

// ============================================================================
// 1. HTML Parsing, DOM Queries, & WHATWG URL Resolution
// ============================================================================

#[test]
fn wpt_html_parsing_void_elements_entities_and_serialization() {
    let html = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>WPT App &amp; Shell</title>
  <link rel="stylesheet" href="/static/app.css">
  <link rel="stylesheet" media="print" href="/static/print.css">
  <link rel="stylesheet" media="screen" href="/static/theme.css">
</head>
<body>
  <header id="hdr">
    <img src="/img/logo.png" alt="Logo &lt;v2&gt;">
    <input type="text" value="hello &amp; world">
  </header>
  <main id="content">
    <p id="lead">Rating: &#x2605; 5 &lt; 10 &amp; verified</p>
  </main>
</body>
</html>"#;

    let dom = parse::parse(html);

    assert!(parse::is_void("meta"));
    assert!(parse::is_void("link"));
    assert!(parse::is_void("img"));
    assert!(parse::is_void("input"));
    assert!(!parse::is_void("div"));

    // Stylesheet links should exclude print-only stylesheets and preserve document order.
    assert_eq!(
        stylesheet_links(&dom),
        vec!["/static/app.css", "/static/theme.css"]
    );
    assert_eq!(image_sources(&dom), vec!["/img/logo.png"]);

    // Entity decoding in text content and attribute values.
    let lead = find_by_id(&dom, "lead");
    assert_eq!(dom.text_content(lead), "Rating: ★ 5 < 10 & verified");

    let hdr = find_by_id(&dom, "hdr");
    let imgs = dom.query(hdr, &css::parse_selector_list("img"), true);
    assert_eq!(imgs.len(), 1);
    assert_eq!(dom.attr(imgs[0], "alt"), Some("Logo <v2>"));

    // Void elements must not swallow following siblings.
    let children: Vec<&str> = dom
        .element_children(hdr)
        .filter_map(|n| dom.tag(n))
        .collect();
    assert_eq!(children, vec!["img", "input"]);

    // Serialization round-trip sanity check.
    let outer = dom.outer_html(lead);
    assert!(outer.starts_with("<p id=\"lead\">"));
    assert!(outer.ends_with("</p>"));
}

#[test]
fn wpt_dom_query_selector_combinators_pseudos_and_live_mutations() {
    let html = r#"
<div id="app">
  <nav class="sidebar">
    <ul class="menu">
      <li id="item-1" class="nav-item active"><a href="/home">Home</a></li>
      <li id="item-2" class="nav-item"><a href="/docs">Docs</a></li>
      <li id="item-3" class="nav-item disabled"><a href="/admin">Admin</a></li>
    </ul>
  </nav>
  <section id="workspace">
    <div id="empty-slot" class="placeholder"></div>
    <article id="card-1" class="card featured"><h2>Card 1</h2></article>
    <article id="card-2" class="card"><h2>Card 2</h2></article>
  </section>
</div>"#;

    let mut dom = parse::parse(html);
    let app = find_by_id(&dom, "app");

    // querySelector (all=false) returns first match in tree order.
    let first_item = dom.query(app, &css::parse_selector_list(".nav-item"), false);
    assert_eq!(first_item, vec![find_by_id(&dom, "item-1")]);

    // querySelectorAll (all=true) with child, sibling, :not, :is, :first-child, :last-child, :empty.
    let enabled_items = dom.query(
        app,
        &css::parse_selector_list("ul.menu > li.nav-item:not(.disabled)"),
        true,
    );
    assert_eq!(
        enabled_items,
        vec![find_by_id(&dom, "item-1"), find_by_id(&dom, "item-2")]
    );

    let adj_sibling = dom.query(app, &css::parse_selector_list("li.active + li"), true);
    assert_eq!(adj_sibling, vec![find_by_id(&dom, "item-2")]);

    let gen_siblings = dom.query(app, &css::parse_selector_list("li.active ~ li"), true);
    assert_eq!(
        gen_siblings,
        vec![find_by_id(&dom, "item-2"), find_by_id(&dom, "item-3")]
    );

    let empty_nodes = dom.query(app, &css::parse_selector_list("div:empty"), true);
    assert_eq!(empty_nodes, vec![find_by_id(&dom, "empty-slot")]);

    let is_matches = dom.query(
        app,
        &css::parse_selector_list(":is(#card-1, #card-2):last-child"),
        true,
    );
    assert_eq!(is_matches, vec![find_by_id(&dom, "card-2")]);

    // Live mutation: toggle class and reorder nodes, ensuring query index stays coherent.
    let item2 = find_by_id(&dom, "item-2");
    let item3 = find_by_id(&dom, "item-3");
    dom.set_attr(item3, "class", "nav-item");
    dom.set_attr(item2, "class", "nav-item disabled");

    let enabled_after = dom.query(
        app,
        &css::parse_selector_list("ul.menu > li.nav-item:not(.disabled)"),
        true,
    );
    assert_eq!(
        enabled_after,
        vec![find_by_id(&dom, "item-1"), find_by_id(&dom, "item-3")]
    );
}

#[test]
fn wpt_whatwg_url_resolution_and_fragment_handling() {
    let base = "https://app.example.com/docs/v2/guide/intro.html?lang=en#top";

    // Absolute URLs pass through intact.
    assert_eq!(
        url::resolve(base, "https://cdn.example.org/lib.js").as_deref(),
        Some("https://cdn.example.org/lib.js")
    );
    // Protocol-relative inherits scheme from base.
    assert_eq!(
        url::resolve(base, "//static.example.com/a.css").as_deref(),
        Some("https://static.example.com/a.css")
    );
    // Root-relative resolves against authority and collapses dot segments.
    assert_eq!(
        url::resolve(base, "/api/../v3/./items?limit=10").as_deref(),
        Some("https://app.example.com/v3/items?limit=10")
    );
    // Relative path with parent directory traversal.
    assert_eq!(
        url::resolve(base, "../reference/./api.html#methods").as_deref(),
        Some("https://app.example.com/docs/v2/reference/api.html#methods")
    );
    // Query-only replaces query and strips fragment.
    assert_eq!(
        url::resolve(base, "?lang=fr").as_deref(),
        Some("https://app.example.com/docs/v2/guide/intro.html?lang=fr")
    );
    // Fragment-only preserves base path & query and swaps fragment.
    assert_eq!(
        url::resolve(base, "#install").as_deref(),
        Some("https://app.example.com/docs/v2/guide/intro.html?lang=en#install")
    );
    // Empty href resolves to base without fragment.
    assert_eq!(
        url::resolve(base, "").as_deref(),
        Some("https://app.example.com/docs/v2/guide/intro.html?lang=en")
    );
    // Non-HTTP(S) schemes return None.
    assert_eq!(url::resolve(base, "javascript:alert(1)"), None);
    assert_eq!(url::resolve(base, "mailto:support@example.com"), None);
    assert_eq!(url::resolve(base, "data:text/plain,hi"), None);

    // Fragment splitting.
    assert_eq!(
        url::fragment("https://example.com/page#sec-4"),
        ("https://example.com/page", Some("sec-4"))
    );
    assert_eq!(
        url::fragment("https://example.com/page"),
        ("https://example.com/page", None)
    );
}

// ============================================================================
// 2. CSS Cascade Layers (`@layer`) & Container Queries (`@container`)
// ============================================================================

#[test]
fn wpt_css_cascade_layers_priority_nesting_and_important_reversal() {
    let mut tree = LayerTree::new();

    // Forward declaration establishes order: reset < theme < components < utilities.
    let declared = tree.register_at_layer(None, "@layer reset, theme, components, utilities;");
    assert_eq!(declared.len(), 4);
    let reset = tree.lookup("reset").unwrap();
    let theme = tree.lookup("theme").unwrap();
    let components = tree.lookup("components").unwrap();
    let utilities = tree.lookup("utilities").unwrap();

    // Dotted nested layer inside `components` and an anonymous layer.
    let comp_btn = tree.declare("components.button").unwrap();
    assert_eq!(tree.full_name(comp_btn), Some("components.button"));
    let anon = tree.declare_anonymous(None);

    // Re-declaring `reset` later does NOT move it ahead of `utilities`.
    assert_eq!(tree.declare("reset"), Some(reset));
    assert!(tree.normal_rank(Some(reset)) < tree.normal_rank(Some(theme)));
    assert!(tree.normal_rank(Some(theme)) < tree.normal_rank(Some(comp_btn)));
    assert!(tree.normal_rank(Some(comp_btn)) < tree.normal_rank(Some(components)));
    assert!(tree.normal_rank(Some(components)) < tree.normal_rank(Some(utilities)));
    assert!(tree.normal_rank(Some(utilities)) < tree.normal_rank(Some(anon)));
    assert!(tree.normal_rank(Some(anon)) < tree.normal_rank(None));

    // Normal declarations: higher-ranked layer wins EVEN WITH LOWER specificity,
    // and unlayered declarations beat all layered declarations.
    let normal_candidates = vec![
        CascadeEntry {
            layer: Some(reset),
            important: false,
            specificity: Specificity(2, 0, 0), // #app #btn
            source_order: 100,
            value: "reset-red",
        },
        CascadeEntry {
            layer: Some(utilities),
            important: false,
            specificity: Specificity(0, 1, 0), // .text-blue
            source_order: 1,
            value: "util-blue",
        },
        CascadeEntry {
            layer: None,
            important: false,
            specificity: Specificity(0, 0, 1), // button
            source_order: 0,
            value: "unlayered-green",
        },
    ];
    assert_eq!(
        tree.resolve_winner(&normal_candidates).map(|e| e.value),
        Some("unlayered-green")
    );
    // Without the unlayered rule, `utilities` beats `reset` despite lower specificity.
    assert_eq!(
        tree.resolve_winner(&normal_candidates[..2]).map(|e| e.value),
        Some("util-blue")
    );

    // `!important` reversal: earlier layers beat later layers, and ALL layered
    // `!important` rules beat unlayered `!important` rules.
    let important_candidates = vec![
        CascadeEntry {
            layer: None,
            important: true,
            specificity: Specificity(3, 0, 0),
            source_order: 999,
            value: "unlayered-important",
        },
        CascadeEntry {
            layer: Some(utilities),
            important: true,
            specificity: Specificity(2, 0, 0),
            source_order: 50,
            value: "utilities-important",
        },
        CascadeEntry {
            layer: Some(reset),
            important: true,
            specificity: Specificity(0, 0, 1),
            source_order: 1,
            value: "reset-important",
        },
    ];
    assert_eq!(
        tree.resolve_winner(&important_candidates).map(|e| e.value),
        Some("reset-important")
    );
}

#[test]
fn wpt_css_container_queries_inline_size_breakpoints_and_units() {
    // Outer named `size` container (desktop shell) + inner `inline-size` card container.
    let shell = Rc::new(
        ContainerContext::named("shell", ContainerType::Size, 1200.0, 800.0)
            .with_style("--theme", "dark")
            .with_style("--density", "compact"),
    );
    let card = ContainerContext::named("card", ContainerType::InlineSize, 480.0, 300.0)
        .with_parent(Rc::clone(&shell))
        .with_style("--accent", "indigo");

    // Inline-size range syntax breakpoints against `card` (480px).
    let q_md = ContainerQuery::parse("(inline-size >= 400px)").unwrap();
    let q_lg = ContainerQuery::parse("(inline-size >= 640px)").unwrap();
    let q_between = ContainerQuery::parse("(320px <= width <= 600px)").unwrap();
    assert!(card.evaluate(&q_md));
    assert!(!card.evaluate(&q_lg));
    assert!(card.evaluate(&q_between));

    // Named container query skips `card` and resolves against ancestor `shell` (1200x800).
    let q_shell_wide =
        ContainerQuery::parse("shell (min-width: 1024px) and (orientation: landscape)").unwrap();
    assert!(card.evaluate(&q_shell_wide));

    // Block-size query cannot be satisfied by `card` (`inline-size` only), so ancestor lookup
    // climbs to `shell` (`size`, height = 800px).
    let q_block = ContainerQuery::parse("(block-size >= 700px)").unwrap();
    assert!(card.evaluate(&q_block));

    // Style queries with boolean combinators and negation.
    let q_dark_compact =
        ContainerQuery::parse("shell style((--theme: dark) and (not (--density: spacious)))")
            .unwrap();
    assert!(card.evaluate(&q_dark_compact));

    let q_light = ContainerQuery::parse("shell style(--theme: light)").unwrap();
    assert!(!card.evaluate(&q_light));

    // Container-query length units (`cqi`, `cqw`, `cqh`, `cqmin`) and vertical writing mode.
    assert!((card.resolve_unit(50.0, ContainerUnit::Cqi).unwrap() - 240.0).abs() < 0.01);
    assert!((card.resolve_length("10cqw").unwrap() - 48.0).abs() < 0.01);
    // `cqh` requires block-size containment -> resolves against `shell` (800px * 10% = 80px).
    assert!((card.resolve_unit(10.0, ContainerUnit::Cqh).unwrap() - 80.0).abs() < 0.01);

    let vertical = ContainerContext::new(ContainerType::Size, 300.0, 500.0)
        .with_writing_mode(WritingMode::VerticalRl);
    assert!((vertical.inline_size() - 500.0).abs() < 0.01);
    assert!((vertical.block_size() - 300.0).abs() < 0.01);
}

#[test]
fn wpt_css_cascade_computed_styles_custom_properties_and_layout() {
    let html = r#"<!DOCTYPE html>
<html>
<head>
<style>
  :root { --brand: #112233; --col-min: 120px; }
  #grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(120px, 1fr)); gap: 16px; }
  #cta { color: var(--brand); }
  #hidden-box { display: none; }
</style>
</head>
<body>
  <div id="grid">
    <a id="cta" href="/start">Get Started</a>
    <div id="hidden-box"><span id="hidden-child">Secret</span></div>
  </div>
</body>
</html>"#;

    let dom = parse::parse(html);
    let computed = styles(&dom, &[], 800, 600);

    // `repeat(auto-fill, minmax(120px, 1fr))` is parsed into `Style::grid_auto`
    // (fixed-point fr: 1fr == 100).
    let grid_id = find_by_id(&dom, "grid");
    let grid_style = computed[grid_id].as_ref().expect("grid style");
    assert_eq!(grid_style.display, Display::Grid);
    assert_eq!(grid_style.gap, 16);
    assert_eq!(
        grid_style.grid_auto,
        Some((Track::MinMax(Len::Px(120), 100), false))
    );

    // CSS custom property `var(--brand)` resolves on `#cta`.
    let cta_id = find_by_id(&dom, "cta");
    let cta_style = computed[cta_id].as_ref().expect("cta style");
    assert_eq!(cta_style.color & 0x00FF_FFFF, 0x0011_2233);

    // `display: none` propagates down to descendants so layout skips them.
    let hidden_child = find_by_id(&dom, "hidden-child");
    assert_eq!(
        computed[hidden_child].as_ref().unwrap().display,
        Display::None
    );

    // End-to-end layout produces the visible link and omits hidden text.
    let page = render(html, 800, 600, &FixedMetricsHost);
    assert!(page.links.iter().any(|l| l.href == "/start"));
    let all_text: String = page
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    assert!(all_text.contains("Get Started"));
    assert!(!all_text.contains("Secret"));
}

// ============================================================================
// 3. CSS Grid & Subgrid Track Sizing
// ============================================================================

#[test]
fn wpt_css_grid_fr_minmax_repeat_and_dense_auto_placement() {
    // Parse track list combining fixed px, repeat(), fr, and minmax().
    let cols = parse_track_list("200px repeat(2, 1fr) minmax(80px, 1fr)");
    assert_eq!(cols.len(), 4);
    assert_eq!(cols[0], TrackSize::Px(200.0));
    assert_eq!(cols[1], TrackSize::Fr(1.0));
    assert_eq!(cols[2], TrackSize::Fr(1.0));
    assert_eq!(
        cols[3],
        TrackSize::minmax(TrackSize::Px(80.0), TrackSize::Fr(1.0))
    );

    // Available width = 830px, 3 column gaps of 10px = 30px -> 800px for tracks.
    // Col 0 = 200px, remaining 600px split equally across 3x 1fr = 200px each (>= 80px min).
    let container = GridContainer::new(cols, vec![TrackSize::Px(60.0), TrackSize::Px(60.0)])
        .with_gaps(10.0, 8.0)
        .with_auto_flow(AutoFlow::RowDense)
        .with_auto_rows(TrackSize::Px(50.0));

    let items = vec![
        // Item 1 placed at col 2..4 (leaves col 1 open on row 1).
        GridItem::new(1)
            .with_col(GridPlacement::range(2, 4))
            .with_row(GridPlacement::line(1)),
        // Item 2 spans 2 columns -> doesn't fit in col 1 or col 4 of row 1, so goes to row 2.
        GridItem::new(2).with_col(GridPlacement::span(2)),
        // Item 3 is 1x1 -> RowDense back-fills the hole at row 1, col 1!
        GridItem::new(3),
    ];

    let layout = layout_grid(&container, &items, 830.0, Some(200.0));
    assert_eq!(layout.cols.len(), 4);
    for (idx, track) in layout.cols.iter().enumerate() {
        assert!(
            (track.size - 200.0).abs() < 0.1,
            "col {idx} expected 200px, got {}",
            track.size
        );
    }
    assert!((layout.cols[1].offset - 210.0).abs() < 0.1);
    assert!((layout.cols[2].offset - 420.0).abs() < 0.1);
    assert!((layout.cols[3].offset - 630.0).abs() < 0.1);

    let p3 = layout.items.iter().find(|p| p.id == 3).unwrap();
    assert_eq!((p3.col_start, p3.row_start), (0, 0));
    assert!((p3.x - 0.0).abs() < 0.1);
    assert!((p3.width - 200.0).abs() < 0.1);

    let p1 = layout.items.iter().find(|p| p.id == 1).unwrap();
    assert_eq!((p1.col_start, p1.col_span), (1, 2));
    // Spans 2 tracks (200 + 200) + 1 gap (10) = 410px.
    assert!((p1.width - 410.0).abs() < 0.1);
}

#[test]
fn wpt_css_subgrid_parent_track_slicing_line_names_and_intrinsic_propagation() {
    let tpl = parse_subgrid_template("subgrid [card-start] [card-mid] [card-end]").unwrap();
    assert_eq!(tpl.local_line_names.len(), 3);
    assert_eq!(tpl.local_line_names[0], vec!["card-start"]);

    // Parent grid has 4 columns: fixed sidebar + 2 Auto tracks + 1fr tail.
    let parent_tracks = vec![
        TrackSize::Px(100.0),
        TrackSize::Auto,
        TrackSize::Auto,
        TrackSize::Fr(1.0),
    ];
    let parent_line_names = vec![
        vec!["outer-start".to_string()],
        vec!["content-start".to_string()],
        vec![],
        vec!["content-end".to_string()],
        vec!["outer-end".to_string()],
    ];

    // Subgrid spans parent tracks 1..3 (the two `Auto` columns) with 8px start / 12px end MBP.
    let placement = SubgridPlacement::new(1, 2).with_mbp(8.0, 12.0);
    let subgrid_items = vec![
        SubgridItemContribution {
            start_track: 0,
            span: 1,
            min_size: 140.0,
            max_size: 160.0,
        },
        SubgridItemContribution {
            start_track: 1,
            span: 1,
            min_size: 180.0,
            max_size: 200.0,
        },
    ];

    let (parent_sizes, subgrid_axis) = SubgridTrackResolver::resolve_axis_with_parent(
        SubgridAxis::Columns,
        &parent_tracks,
        &parent_line_names,
        800.0,
        10.0,
        &placement,
        &tpl.local_line_names,
        None,
        &subgrid_items,
    );

    // Parent auto tracks 1 and 2 expand to accommodate subgrid children + MBP.
    assert!(parent_sizes[1] >= 168.0, "got {}", parent_sizes[1]);
    assert!(parent_sizes[2] >= 212.0, "got {}", parent_sizes[2]);

    // Subgrid inherits sliced track sizes, gap, and merged parent + local 1-based line names.
    assert_eq!(subgrid_axis.tracks.len(), 2);
    assert!((subgrid_axis.gap - 10.0).abs() < 0.01);
    assert_eq!(subgrid_axis.line_index_by_name("content-start"), Some(1));
    assert_eq!(subgrid_axis.line_index_by_name("card-start"), Some(1));
    assert_eq!(subgrid_axis.line_index_by_name("card-mid"), Some(2));
    assert_eq!(subgrid_axis.line_index_by_name("content-end"), Some(3));
    assert_eq!(subgrid_axis.line_index_by_name("card-end"), Some(3));
}

// ============================================================================
// 4. Shadow DOM Encapsulation & W3C Event Dispatch
// ============================================================================

#[test]
fn wpt_shadow_dom_open_closed_encapsulation_and_slot_projection() {
    let mut dom = parse::parse(
        r#"<div id="open-host"><span id="hdr" slot="header">Title</span><p id="body">Body</p></div>
           <div id="closed-host"></div>
           <input id="bad-host" type="text">"#,
    );
    let open_host = find_by_id(&dom, "open-host");
    let closed_host = find_by_id(&dom, "closed-host");
    let bad_host = find_by_id(&dom, "bad-host");
    let hdr_light = find_by_id(&dom, "hdr");
    let body_light = find_by_id(&dom, "body");

    let mut shadows = ShadowDom::new();

    // Open shadow root is visible via both public and internal accessors.
    let open_root_node = shadows
        .attach_shadow(&mut dom, open_host, ShadowRootMode::Open)
        .unwrap()
        .root_node;
    assert!(shadows.public_shadow_root(open_host).is_some());
    assert!(shadows.internal_shadow_root(open_host).is_some());

    // Duplicate shadow root attach fails with AlreadyHasShadowRoot.
    assert_eq!(
        shadows.attach_shadow(&mut dom, open_host, ShadowRootMode::Open),
        Err(ShadowError::AlreadyHasShadowRoot(open_host))
    );

    // Closed shadow root hides from `public_shadow_root` (`element.shadowRoot === null`).
    let _closed_root_node = shadows
        .attach_shadow(&mut dom, closed_host, ShadowRootMode::Closed)
        .unwrap()
        .root_node;
    assert!(shadows.public_shadow_root(closed_host).is_none());
    assert!(shadows.internal_shadow_root(closed_host).is_some());

    // Invalid host tag (`<input>`) is rejected per DOM spec.
    assert_eq!(
        shadows.attach_shadow(&mut dom, bad_host, ShadowRootMode::Open),
        Err(ShadowError::InvalidHost(String::from("input")))
    );

    // Populate open shadow tree with named slot, default slot, and unused fallback slot.
    let header_slot = dom.add(
        open_root_node,
        Kind::Element {
            tag: "slot".into(),
            attrs: vec![("name".into(), "header".into())],
        },
    );
    let default_slot = dom.add(
        open_root_node,
        Kind::Element {
            tag: "slot".into(),
            attrs: vec![],
        },
    );
    let footer_slot = dom.add(
        open_root_node,
        Kind::Element {
            tag: "slot".into(),
            attrs: vec![("name".into(), "footer".into())],
        },
    );
    let fallback = dom.add(
        footer_slot,
        Kind::Element {
            tag: "em".into(),
            attrs: vec![],
        },
    );
    dom.add_text(fallback, "Default Footer");

    // Verify slot assignment and fallback resolution.
    let assignment = shadows.compute_slot_assignment(&dom, open_host).unwrap();
    assert_eq!(assignment.assigned_nodes(header_slot), &[hdr_light]);
    assert_eq!(assignment.assigned_nodes(default_slot), &[body_light]);
    assert!(assignment.assigned_nodes(footer_slot).is_empty());
    assert_eq!(assignment.effective_children(&dom, footer_slot), vec![fallback]);
    assert_eq!(shadows.assigned_slot_public(&dom, hdr_light), Some(header_slot));

    // Flattened composed tree projects slotted light children & fallback into shadow order.
    let composed = flatten_composed_tree(&dom, &shadows, open_host);
    let hdr_pos = composed.iter().position(|&n| n == hdr_light).unwrap();
    let body_pos = composed.iter().position(|&n| n == body_light).unwrap();
    let fb_pos = composed.iter().position(|&n| n == fallback).unwrap();
    assert!(hdr_pos < body_pos && body_pos < fb_pos);
}

#[test]
fn wpt_shadow_dom_scoping_selectors_and_custom_elements_lifecycle() {
    assert!(is_valid_custom_element_name("app-card"));
    assert!(!is_valid_custom_element_name("card"));
    assert!(!is_valid_custom_element_name("font-face"));

    let mut dom = parse::parse(r#"<div id="wrap"><app-card id="c1" theme="dark"></app-card></div>"#);
    let card = find_by_id(&dom, "c1");

    let mut registry = CustomElementsRegistry::new();
    registry
        .define(CustomElementDef::new("app-card").with_observed_attributes(["theme", "elevation"]))
        .unwrap();

    // Upgrade existing tree and verify Connected + AttributeChanged reactions.
    assert_eq!(registry.upgrade_tree(&dom, Dom::ROOT), 1);
    assert_eq!(registry.state(card), CustomElementState::Custom);
    let initial = registry.drain_reactions();
    assert!(initial
        .iter()
        .any(|r| matches!(r, LifecycleReaction::Connected { node, .. } if *node == card)));

    // Mutate observed vs unobserved attributes.
    dom.set_attr(card, "theme", "light");
    registry.notify_attribute_changed(&dom, card, "theme", Some("dark"), Some("light"));
    dom.set_attr(card, "data-ignored", "1");
    registry.notify_attribute_changed(&dom, card, "data-ignored", None, Some("1"));

    let reactions = registry.drain_reactions();
    assert_eq!(reactions.len(), 1);
    assert_eq!(
        reactions[0],
        LifecycleReaction::AttributeChanged {
            node: card,
            tag: String::from("app-card"),
            name: String::from("theme"),
            old_value: Some(String::from("dark")),
            new_value: Some(String::from("light")),
        }
    );

    // Shadow scoping selectors (`:host` and `::slotted`).
    let mut shadows = ShadowDom::new();
    let sr = shadows
        .attach_shadow(&mut dom, card, ShadowRootMode::Open)
        .unwrap()
        .root_node;
    let inner_btn = dom.add(
        sr,
        Kind::Element {
            tag: "button".into(),
            attrs: vec![],
        },
    );

    let host_sel = parse_scoping_selector(":host");
    assert!(can_style_match(&dom, &shadows, sr, card, &host_sel));
    assert!(!can_style_match(&dom, &shadows, sr, inner_btn, &host_sel));

    // Document-scoped regular selector must NOT pierce into shadow tree.
    let btn_sel = parse_scoping_selector("button");
    assert!(!can_style_match(&dom, &shadows, Dom::ROOT, inner_btn, &btn_sel));
    assert!(can_style_match(&dom, &shadows, sr, inner_btn, &btn_sel));
}

#[test]
fn wpt_w3c_event_dispatch_capture_target_bubble_stop_and_shadow_retargeting() {
    let mut dom = parse::parse(r#"<div id="outer"><div id="host"></div></div>"#);
    let outer = find_by_id(&dom, "outer");
    let host = find_by_id(&dom, "host");

    let mut shadows = ShadowDom::new();
    let sr = shadows
        .attach_shadow(&mut dom, host, ShadowRootMode::Open)
        .unwrap()
        .root_node;
    let shadow_btn = dom.add(
        sr,
        Kind::Element {
            tag: "button".into(),
            attrs: vec![("id".into(), "shadow-btn".into())],
        },
    );

    // Retargeting: inside shadow tree target is `shadow_btn`; outside shadow tree target is `host`.
    assert_eq!(retarget(&dom, &shadows, shadow_btn, outer), host);
    assert_eq!(retarget(&dom, &shadows, shadow_btn, sr), shadow_btn);

    // 1. Composed bubbling event crosses shadow boundary in capture -> target -> bubble order.
    let log: Rc<RefCell<Vec<(String, EventPhase, Option<NodeId>)>>> = Rc::new(RefCell::new(vec![]));
    let mut dispatcher = EventDispatcher::new();

    for (label, node, opts) in [
        ("outer-cap", outer, ListenerOptions::capture()),
        ("host-cap", host, ListenerOptions::capture()),
        ("btn-target", shadow_btn, ListenerOptions::bubble()),
        ("host-bub", host, ListenerOptions::bubble()),
        ("outer-bub", outer, ListenerOptions::bubble().with_once(true)),
    ] {
        let log_c = Rc::clone(&log);
        let label_s = String::from(label);
        dispatcher.add_event_listener(node, "click", opts, move |ev| {
            log_c
                .borrow_mut()
                .push((label_s.clone(), ev.event_phase, ev.target));
        });
    }

    let mut composed_ev = DomEvent::new("click", true, true, true);
    let res = dispatcher.dispatch(&dom, &shadows, shadow_btn, &mut composed_ev);
    assert_eq!(res.listeners_invoked, 5);
    // Per W3C DOM spec, at the shadow host `currentTarget == retargeted target`, so
    // `event_phase` is `AtTarget` for both capture and bubble listeners on `host`.
    assert_eq!(
        *log.borrow(),
        vec![
            ("outer-cap".into(), EventPhase::Capturing, Some(host)),
            ("host-cap".into(), EventPhase::AtTarget, Some(host)),
            ("btn-target".into(), EventPhase::AtTarget, Some(shadow_btn)),
            ("host-bub".into(), EventPhase::AtTarget, Some(host)),
            ("outer-bub".into(), EventPhase::Bubbling, Some(host)),
        ]
    );

    // Composed path hides closed shadow internals from outer listeners.
    let closed_host = dom.add(
        outer,
        Kind::Element {
            tag: "div".into(),
            attrs: vec![],
        },
    );
    let closed_sr = shadows
        .attach_shadow(&mut dom, closed_host, ShadowRootMode::Closed)
        .unwrap()
        .root_node;
    let closed_btn = dom.add(
        closed_sr,
        Kind::Element {
            tag: "button".into(),
            attrs: vec![],
        },
    );
    let closed_path = build_propagation_path(&dom, &shadows, closed_btn, true);
    let outer_path = composed_path_for_listener(&dom, &shadows, &closed_path, outer);
    assert!(!outer_path.contains(&closed_btn));
    assert!(!outer_path.contains(&closed_sr));
    assert!(outer_path.contains(&closed_host));

    // 2. Non-composed event stops at the shadow root boundary (never reaches `outer`).
    log.borrow_mut().clear();
    let mut non_composed = DomEvent::new("click", true, true, false);
    dispatcher.dispatch(&dom, &shadows, shadow_btn, &mut non_composed);
    let labels: Vec<String> = log.borrow().iter().map(|(l, _, _)| l.clone()).collect();
    assert_eq!(labels, vec!["btn-target"]);

    // 3. `stop_propagation()` halts bubbling before reaching `outer`.
    let mut stop_dispatcher = EventDispatcher::new();
    let hit_outer = Rc::new(RefCell::new(false));
    let hit_outer_c = Rc::clone(&hit_outer);
    stop_dispatcher.add_event_listener(host, "input", ListenerOptions::bubble(), |ev| {
        ev.stop_propagation();
        ev.prevent_default();
    });
    stop_dispatcher.add_event_listener(outer, "input", ListenerOptions::bubble(), move |_| {
        *hit_outer_c.borrow_mut() = true;
    });
    let mut input_ev = DomEvent::new("input", true, true, true);
    let stop_res = stop_dispatcher.dispatch(&dom, &shadows, shadow_btn, &mut input_ev);
    assert!(stop_res.default_prevented);
    assert!(!*hit_outer.borrow());
}

// ============================================================================
// 5. MutationObserver & DOM Range / Selection
// ============================================================================

#[test]
fn wpt_mutation_observer_subtree_attributes_childlist_and_microtask_delivery() {
    let mut dom = parse::parse(r#"<div id="root"><p id="p1" class="v1" data-x="0">Hello</p></div>"#);
    let root = find_by_id(&dom, "root");
    let p1 = find_by_id(&dom, "p1");
    let text_node = dom.nodes[p1].children[0];

    let delivered = Rc::new(RefCell::new(Vec::new()));
    let delivered_c = Rc::clone(&delivered);

    let mut hub = MutationObserverHub::new();
    let obs_id = hub.register(move |records| {
        delivered_c.borrow_mut().extend(records);
    });

    hub.observe(
        obs_id,
        root,
        MutationObserverInit::new()
            .with_child_list(true)
            .with_attributes(true)
            .with_character_data(true)
            .with_subtree(true)
            .with_attribute_old_value(true)
            .with_character_data_old_value(true)
            .with_attribute_filter(["class"]),
    )
    .unwrap();

    // Attribute mutation on filtered attr ("class") IS recorded; unfiltered ("data-x") is ignored.
    hub.set_attribute(&mut dom, p1, "class", "v2");
    hub.set_attribute(&mut dom, p1, "data-x", "99");

    // CharacterData mutation on descendant text node IS recorded with old_value.
    hub.set_character_data(&mut dom, text_node, "Hello World");

    // ChildList append + remove IS recorded.
    let span = dom.create(Kind::Element {
        tag: "span".into(),
        attrs: vec![],
    });
    assert!(hub.append_child(&mut dom, root, span));
    assert!(hub.remove_child(&mut dom, span));

    assert!(hub.is_microtask_queued());
    let flushed = hub.flush_microtasks();
    assert_eq!(flushed, 4);

    let recs = delivered.borrow();
    assert_eq!(recs.len(), 4);

    assert_eq!(recs[0].mutation_type, MutationType::Attributes);
    assert_eq!(recs[0].attribute_name.as_deref(), Some("class"));
    assert_eq!(recs[0].old_value.as_deref(), Some("v1"));

    assert_eq!(recs[1].mutation_type, MutationType::CharacterData);
    assert_eq!(recs[1].old_value.as_deref(), Some("Hello"));

    assert_eq!(recs[2].mutation_type, MutationType::ChildList);
    assert_eq!(recs[2].added_nodes, vec![span]);

    assert_eq!(recs[3].mutation_type, MutationType::ChildList);
    assert_eq!(recs[3].removed_nodes, vec![span]);

    // Disconnecting stops further delivery.
    assert!(hub.disconnect(obs_id));
    hub.set_attribute(&mut dom, p1, "class", "v3");
    assert_eq!(hub.flush_microtasks(), 0);
}

#[test]
fn wpt_dom_range_extraction_boundary_comparison_deletion_and_selection() {
    let mut dom = parse::parse(r#"<div id="doc"><p id="a">Alpha Beta</p><p id="b">Gamma Delta</p></div>"#);
    let doc = find_by_id(&dom, "doc");
    let pa = find_by_id(&dom, "a");
    let pb = find_by_id(&dom, "b");
    let ta = dom.nodes[pa].children[0];
    let tb = dom.nodes[pb].children[0];

    // Cross-element range from "Beta" in <p id="a"> through "Gamma" in <p id="b">.
    let mut r1 = DomRange::new(doc);
    r1.set_start(&dom, ta, 6).unwrap();
    r1.set_end(&dom, tb, 5).unwrap();
    assert!(!r1.is_collapsed());
    assert_eq!(r1.common_ancestor_container(&dom), Some(doc));
    assert_eq!(r1.extract_text(&dom), "BetaGamma");

    // Second range strictly inside <p id="b"> for boundary comparisons.
    let mut r2 = DomRange::new(pb);
    r2.set_start(&dom, tb, 6).unwrap();
    r2.set_end(&dom, tb, 11).unwrap();
    assert_eq!(r2.extract_text(&dom), "Delta");

    assert_eq!(
        r1.compare_boundary_points(&dom, BoundaryCompare::StartToStart, &r2)
            .unwrap(),
        Ordering::Less
    );
    assert_eq!(
        compare_points(&dom, BoundaryPoint::new(ta, 6), BoundaryPoint::new(tb, 5)).unwrap(),
        Ordering::Less
    );

    // Deleting r1 removes "Beta" and "Gamma", leaving "Alpha " and " Delta", and collapses r1.
    r1.delete_contents(&mut dom).unwrap();
    assert!(r1.is_collapsed());
    assert_eq!(dom.text_content(pa), "Alpha ");
    assert_eq!(dom.text_content(pb), " Delta");

    // DomSelection supports backward selection (anchor after focus) and text extraction.
    let mut sel = DomSelection::new();
    sel.set_base_and_extent(&dom, tb, 6, tb, 1).unwrap();
    assert!(sel.is_backward(&dom));
    assert_eq!(sel.selected_text(&dom), "Delta");
    sel.delete_from_document(&mut dom).unwrap();
    assert_eq!(dom.text_content(pb), " ");
}

// ============================================================================
// 6. CSS Animations / Transitions & Accessibility Tree (`a11y_tree`)
// ============================================================================

#[test]
fn wpt_css_keyframes_animations_and_transitions_cubic_bezier_interpolation() {
    let mut timeline = AnimationTimeline::new();
    let card_node: NodeId = 42;

    // Compositor-only vs layout-triggering dirty flag classification.
    assert!(classify_property_dirty_flags("opacity").is_compositor_only());
    assert!(classify_property_dirty_flags("transform").is_compositor_only());
    assert!(classify_property_dirty_flags("width").needs_layout());
    assert!(classify_property_dirty_flags("background-color").contains(DirtyFlags::Paint));

    // Cubic-bezier easing endpoints and ease-in-out symmetry.
    let bezier = TimingFunction::CubicBezier(0.42, 0.0, 0.58, 1.0);
    assert!((bezier.sample(0.0) - 0.0).abs() < 1e-4);
    assert!((bezier.sample(0.5) - 0.5).abs() < 1e-2);
    assert!((bezier.sample(1.0) - 1.0).abs() < 1e-4);

    // `@keyframes slideFade`: 2 iterations, Alternate, FillMode::Both, 100ms delay, 200ms duration.
    let opacity_track = KeyframeTrack::new(
        "opacity",
        vec![
            Keyframe::new(0.0, AnimatedValue::Scalar(0.0)),
            Keyframe::new(1.0, AnimatedValue::Scalar(1.0)),
        ],
    );
    let transform_track = KeyframeTrack::new(
        "transform",
        vec![
            Keyframe::new(0.0, AnimatedValue::Transform(Transform2d::translate(0.0, 0.0))),
            Keyframe::new(
                1.0,
                AnimatedValue::Transform(Transform2d::translate(100.0, 0.0)),
            ),
        ],
    );
    let anim_id = timeline.add_animation(
        card_node,
        "slideFade",
        vec![opacity_track, transform_track],
        0.0,
        100.0,
        200.0,
        IterationCount::Finite(2.0),
        TimingFunction::Linear,
        FillMode::Both,
        PlaybackDirection::Alternate,
    );

    // During delay (t=50ms), FillMode::Both holds the 0% keyframe.
    let s_delay = timeline.sample(50.0);
    assert_eq!(s_delay.get(card_node, "opacity"), Some(AnimatedValue::Scalar(0.0)));
    assert!(s_delay.dirty_flags_for(card_node).is_compositor_only());

    // Midpoint of iteration 1 (t=200ms -> progress=0.5).
    let s_mid1 = timeline.sample(200.0);
    assert_eq!(s_mid1.get(card_node, "opacity"), Some(AnimatedValue::Scalar(0.5)));
    assert_eq!(
        s_mid1.get(card_node, "transform"),
        Some(AnimatedValue::Transform(Transform2d::translate(50.0, 0.0)))
    );

    // Pause at t=200ms: sampling at t=280ms stays frozen at 0.5, then resumes cleanly.
    assert!(timeline.pause_animation(anim_id, 200.0));
    assert_eq!(
        timeline.sample(280.0).get(card_node, "opacity"),
        Some(AnimatedValue::Scalar(0.5))
    );
    assert!(timeline.resume_animation(anim_id, 280.0));

    // CSS Transition with cubic-bezier color interpolation + mid-flight retargeting.
    let btn_node: NodeId = 77;
    timeline.start_transition(
        btn_node,
        "color",
        AnimatedValue::Color(Rgba::new(0, 0, 0, 255)),
        AnimatedValue::Color(Rgba::new(200, 100, 50, 255)),
        0.0,
        0.0,
        100.0,
        TimingFunction::EaseInOut,
    );
    let mid_color = timeline.sample(50.0).get(btn_node, "color");
    match mid_color {
        Some(AnimatedValue::Color(c)) => {
            assert!((c.r as i32 - 100).abs() <= 4, "r={}", c.r);
            assert!((c.g as i32 - 50).abs() <= 4, "g={}", c.g);
            assert!((c.b as i32 - 25).abs() <= 4, "b={}", c.b);
        }
        other => panic!("expected interpolated Color, got {other:?}"),
    }
}

#[test]
fn wpt_a11y_tree_aria_roles_accessible_name_and_description() {
    let html = r#"<!DOCTYPE html>
<html>
<head><title>Settings</title></head>
<body>
  <header><h1 id="page-title">Account Settings</h1></header>
  <nav aria-label="Primary">
    <a id="nav-home" href="/">Home</a>
  </nav>
  <main>
    <label for="email">Email Address</label>
    <input id="email" type="email" aria-describedby="email-hint">
    <span id="email-hint">We never share your email.</span>
    <button id="save-btn" aria-labelledby="page-title">Save</button>
    <div id="custom-switch" role="switch" aria-checked="true" aria-label="Dark Mode"></div>
    <div id="decorative" aria-hidden="true"><button id="ghost">Hidden</button></div>
  </main>
  <footer>Copyright</footer>
</body>
</html>"#;

    let dom = parse::parse(html);
    let tree = A11yTree::from_html(html);

    assert_eq!(tree.root().role, AriaRole::RootWebArea);
    assert_eq!(tree.root().name, "Settings");

    // Landmarks: banner (<header>), navigation (<nav>), main (<main>), contentinfo (<footer>).
    let landmark_roles: Vec<AriaRole> = tree
        .landmarks()
        .into_iter()
        .filter_map(|id| tree.get(id).map(|n| n.role))
        .collect();
    assert!(landmark_roles.contains(&AriaRole::Banner));
    assert!(landmark_roles.contains(&AriaRole::Navigation));
    assert!(landmark_roles.contains(&AriaRole::Main));
    assert!(landmark_roles.contains(&AriaRole::ContentInfo));

    // Accessible name precedence: `aria-labelledby` overrides text content; `<label for>` names `<input>`.
    let save_btn = find_by_id(&dom, "save-btn");
    assert_eq!(compute_accessible_name(&dom, save_btn), "Account Settings");

    let email = find_by_id(&dom, "email");
    assert_eq!(compute_accessible_name(&dom, email), "Email Address");
    assert_eq!(
        compute_accessible_description(&dom, email),
        "We never share your email."
    );

    // Explicit ARIA role & properties.
    let sw = find_by_id(&dom, "custom-switch");
    assert_eq!(resolve_role_in_dom(&dom, sw), AriaRole::Switch);
    let sw_a11y = tree.find_by_dom_id(sw).expect("switch in a11y tree");
    assert_eq!(sw_a11y.name, "Dark Mode");

    // `aria-hidden="true"` subtree is pruned from the accessibility tree.
    let ghost = find_by_id(&dom, "ghost");
    assert!(tree.find_by_dom_id(ghost).is_none());

    // Text summary & JSON export contain semantic structure.
    assert!(tree.to_text_summary().contains("Account Settings"));
    assert!(tree.to_json().contains("\"role\":\"switch\""));
}

#[test]
fn wpt_a11y_focus_walker_tabindex_order_and_live_region_announcements() {
    let html_before = r#"<!DOCTYPE html>
<html><body>
  <button id="b0">Zero-Order</button>
  <button id="b2" tabindex="2">Second</button>
  <button id="b1" tabindex="1">First</button>
  <button id="bneg" tabindex="-1">Programmatic Only</button>
  <button id="bdis" disabled>Disabled</button>
  <div id="status" aria-live="polite">Idle</div>
  <div id="alert" role="alert"></div>
</body></html>"#;

    let html_after = r#"<!DOCTYPE html>
<html><body>
  <button id="b0">Zero-Order</button>
  <button id="b2" tabindex="2">Second</button>
  <button id="b1" tabindex="1">First</button>
  <button id="bneg" tabindex="-1">Programmatic Only</button>
  <button id="bdis" disabled>Disabled</button>
  <div id="status" aria-live="polite">Saved draft</div>
  <div id="alert" role="alert">Connection lost</div>
</body></html>"#;

    let tree_before = A11yTree::from_html(html_before);
    let tree_after = A11yTree::from_html(html_after);

    // Sequential keyboard Tab order: positive tabindex ascending (1, 2), then DOM order (0/native).
    // `tabindex="-1"` and `disabled` are excluded.
    let mut walker = FocusWalker::new(&tree_before);
    assert_eq!(walker.len(), 3);

    let first = walker.next().unwrap();
    let second = walker.next().unwrap();
    let third = walker.next().unwrap();
    assert_eq!(tree_before.get(first).unwrap().name, "First");
    assert_eq!(tree_before.get(second).unwrap().name, "Second");
    assert_eq!(tree_before.get(third).unwrap().name, "Zero-Order");

    // Wrapping wraps back to the first focusable node.
    assert_eq!(walker.next_wrapping(), Some(first));
    assert_eq!(walker.prev_wrapping(), Some(third));

    // Live region diff prioritizes Assertive (`role="alert"`) ahead of Polite (`aria-live="polite"`).
    let mut diff = LiveRegionDiff::diff(&tree_before, &tree_after);
    assert_eq!(diff.len(), 2);

    let a1 = diff.pop_next().unwrap();
    assert_eq!(a1.politeness, AriaLive::Assertive);
    assert_eq!(a1.role, AriaRole::Alert);
    assert_eq!(a1.text, "Connection lost");

    let a2 = diff.pop_next().unwrap();
    assert_eq!(a2.politeness, AriaLive::Polite);
    assert_eq!(a2.text, "Saved draft");
}
