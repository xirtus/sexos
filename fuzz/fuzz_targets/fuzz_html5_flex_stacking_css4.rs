// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_html::css4_selectors_funcs::{
    desugar_nested_css, desugar_nested_css_to_string, eval_css_math, eval_media_query,
    parse_an_plus_b, parse_at_property, ColorScheme, CustomPropertyEnv, DomElement, DomTree,
    ElementState, HoverCapability, LengthContext, MathError, MediaEnv, MediaType,
    PointerCapability, ReducedMotion, Selector4, SupportsRegistry,
};
use sex_html::flexbox_layout::{
    compute_container_intrinsic_sizes, compute_flexbox_layout, AlignContent, AlignItems, AlignSelf,
    Edges as FlexEdges, FlexBasis, FlexContainerStyle, FlexDirection, FlexItem, FlexWrap,
    JustifyContent,
};
use sex_html::html5_tree_builder::{
    decode_entities, Html5Tokenizer, Html5TreeBuilder, PreloadScanner, MAX_DOM_DEPTH,
};
use sex_html::stacking_scroll::{
    resolve_positioned_rect, DisplayKind, Edges as ScrollEdges, Insets, Isolation, OverflowMode,
    PointerEvents, Position, PositionInput, Rect, ScrollContainer, ScrollSnapAlign, ScrollSnapAxis,
    ScrollSnapType, SnapTarget, StackingContextTree, StackingNode, ZIndex,
};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_i16(&mut self) -> i16 {
        let b0 = self.next_u8();
        let b1 = self.next_u8();
        i16::from_le_bytes([b0, b1])
    }

    fn next_finite_f32(&mut self, min: f32, max: f32) -> f32 {
        let raw = u16::from_le_bytes([self.next_u8(), self.next_u8()]);
        let t = f32::from(raw) / f32::from(u16::MAX);
        min + t * (max - min)
    }

    fn next_opt_f32(&mut self, min: f32, max: f32) -> Option<f32> {
        if self.next_bool() {
            Some(self.next_finite_f32(min, max))
        } else {
            None
        }
    }

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let want = self.next_u8() as usize;
        let avail = self.data.len().saturating_sub(self.pos);
        let len = (want).min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }

    fn next_string(&mut self, max_len: usize) -> String {
        String::from_utf8_lossy(self.next_bytes(max_len)).into_owned()
    }
}

fn fuzz_html5_tree_builder(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let html = String::from_utf8_lossy(&raw[..raw.len().min(2048)]);

    // 1. Tokenize, decode entities, and run PreloadScanner on raw HTML.
    let _ = decode_entities(&html);
    let tokens = Html5Tokenizer::tokenize_all(&html);
    let _ = tokens.len();
    let preload = PreloadScanner::scan(&html);
    let _ = preload.resources.len();

    // 2. Parse with default MAX_DOM_DEPTH and verify depth invariant.
    let doc = Html5TreeBuilder::parse(&html);
    let depth = doc.max_tree_depth();
    assert!(
        depth <= MAX_DOM_DEPTH + 1,
        "Html5TreeBuilder::parse exceeded MAX_DOM_DEPTH ({}): got {}",
        MAX_DOM_DEPTH,
        depth
    );
    let _ = doc.serialize(doc.root);
    let _ = doc.text_content(doc.root);
    let _ = doc.find_first_element("body");

    // 3. Parse with a custom small depth cap and verify enforcement.
    let custom_cap = 4 + usize::from(c.next_u8() % 24);
    let doc_capped = Html5TreeBuilder::parse_with_max_depth(&html, custom_cap);
    let capped_depth = doc_capped.max_tree_depth();
    assert!(
        capped_depth <= custom_cap + 1,
        "parse_with_max_depth({}) exceeded cap: got {}",
        custom_cap,
        capped_depth
    );

    // 4. Adversarial deep nesting beyond MAX_DOM_DEPTH must never overflow stack or breach cap.
    let extra = usize::from(c.next_u8() % 48) + 16;
    let nesting = MAX_DOM_DEPTH + extra;
    let tag = match c.next_u8() % 3 {
        0 => "div",
        1 => "span",
        _ => "section",
    };
    let mut deep_html = String::with_capacity(nesting * (tag.len() * 2 + 5) + 64);
    deep_html.push_str("<!DOCTYPE html><html><body>");
    for _ in 0..nesting {
        deep_html.push('<');
        deep_html.push_str(tag);
        deep_html.push('>');
    }
    deep_html.push_str("leaf");
    for _ in 0..nesting {
        deep_html.push_str("</");
        deep_html.push_str(tag);
        deep_html.push('>');
    }
    deep_html.push_str("</body></html>");

    let deep_doc = Html5TreeBuilder::parse(&deep_html);
    let deep_depth = deep_doc.max_tree_depth();
    assert!(
        deep_depth <= MAX_DOM_DEPTH + 1,
        "adversarial {}x <{}> nesting breached MAX_DOM_DEPTH ({}): got {}",
        nesting,
        tag,
        MAX_DOM_DEPTH,
        deep_depth
    );
    let _ = PreloadScanner::scan(&deep_html);
}

fn fuzz_flexbox_layout(c: &mut ByteCursor<'_>) {
    let direction = match c.next_u8() % 4 {
        0 => FlexDirection::Row,
        1 => FlexDirection::RowReverse,
        2 => FlexDirection::Column,
        _ => FlexDirection::ColumnReverse,
    };
    let wrap = match c.next_u8() % 3 {
        0 => FlexWrap::NoWrap,
        1 => FlexWrap::Wrap,
        _ => FlexWrap::WrapReverse,
    };
    let justify_content = match c.next_u8() % 6 {
        0 => JustifyContent::FlexStart,
        1 => JustifyContent::FlexEnd,
        2 => JustifyContent::Center,
        3 => JustifyContent::SpaceBetween,
        4 => JustifyContent::SpaceAround,
        _ => JustifyContent::SpaceEvenly,
    };
    let align_items = match c.next_u8() % 5 {
        0 => AlignItems::Stretch,
        1 => AlignItems::FlexStart,
        2 => AlignItems::FlexEnd,
        3 => AlignItems::Center,
        _ => AlignItems::Baseline,
    };
    let align_content = match c.next_u8() % 7 {
        0 => AlignContent::Stretch,
        1 => AlignContent::FlexStart,
        2 => AlignContent::FlexEnd,
        3 => AlignContent::Center,
        4 => AlignContent::SpaceBetween,
        5 => AlignContent::SpaceAround,
        _ => AlignContent::SpaceEvenly,
    };

    let container = FlexContainerStyle {
        direction,
        wrap,
        justify_content,
        align_items,
        align_content,
        row_gap: c.next_finite_f32(-16.0, 64.0),
        column_gap: c.next_finite_f32(-16.0, 64.0),
        padding: FlexEdges::new(
            c.next_finite_f32(-8.0, 48.0),
            c.next_finite_f32(-8.0, 48.0),
            c.next_finite_f32(-8.0, 48.0),
            c.next_finite_f32(-8.0, 48.0),
        ),
        width: c.next_opt_f32(-32.0, 2400.0),
        height: c.next_opt_f32(-32.0, 1600.0),
    };

    let item_count = usize::from(c.next_u8() % 18);
    let mut items = Vec::with_capacity(item_count);
    for i in 0..item_count {
        let basis = match c.next_u8() % 4 {
            0 => FlexBasis::Auto,
            1 => FlexBasis::Content,
            2 => FlexBasis::Px(c.next_finite_f32(-20.0, 600.0)),
            _ => FlexBasis::Percent(c.next_finite_f32(-10.0, 150.0)),
        };
        let align_self = match c.next_u8() % 6 {
            0 => AlignSelf::Auto,
            1 => AlignSelf::Stretch,
            2 => AlignSelf::FlexStart,
            3 => AlignSelf::FlexEnd,
            4 => AlignSelf::Center,
            _ => AlignSelf::Baseline,
        };
        let min_c = c.next_finite_f32(-10.0, 200.0);
        let max_c = c.next_finite_f32(-10.0, 500.0);

        let mut item = FlexItem::new(i as u64 + 1);
        item.order = i32::from(c.next_i16() % 7);
        item.flex_grow = c.next_finite_f32(-2.0, 8.0);
        item.flex_shrink = c.next_finite_f32(-2.0, 8.0);
        item.flex_basis = basis;
        item.min_main = c.next_opt_f32(-10.0, 300.0);
        item.max_main = c.next_opt_f32(-10.0, 600.0);
        item.min_cross = c.next_opt_f32(-10.0, 200.0);
        item.max_cross = c.next_opt_f32(-10.0, 400.0);
        item.margin = FlexEdges::new(
            c.next_finite_f32(-24.0, 32.0),
            c.next_finite_f32(-24.0, 32.0),
            c.next_finite_f32(-24.0, 32.0),
            c.next_finite_f32(-24.0, 32.0),
        );
        item.align_self = align_self;
        item.intrinsic_min_content = min_c;
        item.intrinsic_max_content = max_c;
        item.intrinsic_cross = c.next_finite_f32(-10.0, 240.0);
        item.baseline = c.next_opt_f32(0.0, 120.0);
        items.push(item);
    }

    let layout = compute_flexbox_layout(&container, &items);
    assert!(
        layout.container_width.is_finite() && layout.container_height.is_finite(),
        "flexbox container size must be finite: ({}, {})",
        layout.container_width,
        layout.container_height
    );
    assert_eq!(layout.items.len(), items.len());

    for item in &layout.items {
        assert!(
            item.rect.x.is_finite()
                && item.rect.y.is_finite()
                && item.rect.width.is_finite()
                && item.rect.height.is_finite()
                && item.main_size.is_finite()
                && item.cross_size.is_finite(),
            "flexbox item {:?} produced non-finite geometry",
            item
        );
    }
    for line in &layout.lines {
        assert!(
            line.main_size.is_finite()
                && line.cross_start.is_finite()
                && line.cross_size.is_finite(),
            "flexbox line {:?} produced non-finite geometry",
            line
        );
    }

    let (min_intrinsic, max_intrinsic) = compute_container_intrinsic_sizes(&container, &items);
    assert!(
        min_intrinsic.is_finite() && max_intrinsic.is_finite(),
        "flexbox intrinsic sizes must be finite: ({}, {})",
        min_intrinsic,
        max_intrinsic
    );
}

fn fuzz_stacking_scroll(c: &mut ByteCursor<'_>) {
    // 1. Positioned layout resolution across all CSS position modes.
    let position = match c.next_u8() % 5 {
        0 => Position::Static,
        1 => Position::Relative,
        2 => Position::Absolute,
        3 => Position::Fixed,
        _ => Position::Sticky,
    };
    let mut pos_in = PositionInput::new(
        position,
        Rect::new(
            c.next_finite_f32(-200.0, 800.0),
            c.next_finite_f32(-200.0, 800.0),
            c.next_finite_f32(0.0, 400.0),
            c.next_finite_f32(0.0, 400.0),
        ),
        Insets::new(
            c.next_opt_f32(-100.0, 300.0),
            c.next_opt_f32(-100.0, 300.0),
            c.next_opt_f32(-100.0, 300.0),
            c.next_opt_f32(-100.0, 300.0),
        ),
        Rect::new(0.0, 0.0, c.next_finite_f32(0.0, 1280.0), c.next_finite_f32(0.0, 2400.0)),
        Rect::new(0.0, 0.0, 1280.0, 720.0),
    );
    pos_in.margins = ScrollEdges::new(
        c.next_finite_f32(-20.0, 40.0),
        c.next_finite_f32(-20.0, 40.0),
        c.next_finite_f32(-20.0, 40.0),
        c.next_finite_f32(-20.0, 40.0),
    );
    pos_in.explicit_width = c.next_opt_f32(0.0, 600.0);
    pos_in.explicit_height = c.next_opt_f32(0.0, 600.0);
    if c.next_bool() {
        pos_in.scroll_viewport = Some(Rect::new(
            c.next_finite_f32(0.0, 200.0),
            c.next_finite_f32(0.0, 600.0),
            c.next_finite_f32(100.0, 1280.0),
            c.next_finite_f32(100.0, 720.0),
        ));
    }
    let resolved = resolve_positioned_rect(&pos_in);
    assert!(
        resolved.x.is_finite()
            && resolved.y.is_finite()
            && resolved.width.is_finite()
            && resolved.height.is_finite(),
        "resolve_positioned_rect produced non-finite rect: {:?}",
        resolved
    );

    // 2. StackingContextTree build, paint_order, and hit_test.
    let node_count = 1 + usize::from(c.next_u8() % 14);
    let mut nodes = Vec::with_capacity(node_count);
    for idx in 0..node_count {
        let id = idx as u64 + 1;
        let parent = if idx == 0 {
            None
        } else {
            Some((u64::from(c.next_u8()) % (idx as u64)) + 1)
        };
        let rect = Rect::new(
            c.next_finite_f32(-50.0, 400.0),
            c.next_finite_f32(-50.0, 400.0),
            c.next_finite_f32(0.0, 300.0),
            c.next_finite_f32(0.0, 300.0),
        );
        let mut node = StackingNode::new(id, parent, rect);
        node.position = match c.next_u8() % 5 {
            0 => Position::Static,
            1 => Position::Relative,
            2 => Position::Absolute,
            3 => Position::Fixed,
            _ => Position::Sticky,
        };
        node.z_index = if c.next_bool() {
            ZIndex::Integer(i32::from(c.next_i16() % 32))
        } else {
            ZIndex::Auto
        };
        node.opacity = c.next_finite_f32(0.0, 1.0);
        node.has_transform = c.next_bool();
        node.isolation = if c.next_bool() {
            Isolation::Isolate
        } else {
            Isolation::Auto
        };
        node.display = match c.next_u8() % 3 {
            0 => DisplayKind::Block,
            1 => DisplayKind::Inline,
            _ => DisplayKind::Float,
        };
        node.visible = c.next_bool();
        node.pointer_events = if c.next_bool() {
            PointerEvents::Auto
        } else {
            PointerEvents::None
        };
        if c.next_bool() {
            node.clip_rect = Some(Rect::new(0.0, 0.0, 320.0, 320.0));
        }
        nodes.push(node);
    }

    let tree = StackingContextTree::build(&nodes);
    let order = tree.paint_order();
    let _ = order.node_ids();
    let hx = c.next_finite_f32(-50.0, 450.0);
    let hy = c.next_finite_f32(-50.0, 450.0);
    let _ = tree.hit_test(hx, hy);
    let _ = tree.hit_test_all(hx, hy);
    let _ = tree.is_stacking_context(1);

    // 3. ScrollContainer clamping, momentum decay, and scroll-snap.
    let overflow_x = match c.next_u8() % 4 {
        0 => OverflowMode::Visible,
        1 => OverflowMode::Hidden,
        2 => OverflowMode::Scroll,
        _ => OverflowMode::Auto,
    };
    let overflow_y = match c.next_u8() % 4 {
        0 => OverflowMode::Visible,
        1 => OverflowMode::Hidden,
        2 => OverflowMode::Scroll,
        _ => OverflowMode::Auto,
    };
    let mut scroller = ScrollContainer::new(
        c.next_finite_f32(0.0, 1280.0),
        c.next_finite_f32(0.0, 720.0),
        c.next_finite_f32(0.0, 4000.0),
        c.next_finite_f32(0.0, 4000.0),
        overflow_x,
        overflow_y,
    );
    let snap_axis = match c.next_u8() % 4 {
        0 => ScrollSnapAxis::None,
        1 => ScrollSnapAxis::X,
        2 => ScrollSnapAxis::Y,
        _ => ScrollSnapAxis::Both,
    };
    scroller.snap_type = if c.next_bool() {
        ScrollSnapType::mandatory(snap_axis)
    } else {
        ScrollSnapType::proximity(snap_axis, c.next_finite_f32(0.0, 120.0))
    };
    let target_count = usize::from(c.next_u8() % 6);
    for t in 0..target_count {
        let align_x = match c.next_u8() % 4 {
            0 => ScrollSnapAlign::None,
            1 => ScrollSnapAlign::Start,
            2 => ScrollSnapAlign::Center,
            _ => ScrollSnapAlign::End,
        };
        let align_y = match c.next_u8() % 4 {
            0 => ScrollSnapAlign::None,
            1 => ScrollSnapAlign::Start,
            2 => ScrollSnapAlign::Center,
            _ => ScrollSnapAlign::End,
        };
        scroller.snap_targets.push(SnapTarget {
            node_id: t as u64 + 1,
            rect: Rect::new(
                c.next_finite_f32(0.0, 2000.0),
                c.next_finite_f32(0.0, 2000.0),
                c.next_finite_f32(10.0, 400.0),
                c.next_finite_f32(10.0, 400.0),
            ),
            align_x,
            align_y,
        });
    }
    scroller.scroll_to(c.next_finite_f32(-500.0, 5000.0), c.next_finite_f32(-500.0, 5000.0));
    scroller.scroll_by(c.next_finite_f32(-400.0, 400.0), c.next_finite_f32(-400.0, 400.0));
    scroller.fling(c.next_finite_f32(-3000.0, 3000.0), c.next_finite_f32(-3000.0, 3000.0));
    for _ in 0..8 {
        if !scroller.step_momentum(0.016) {
            break;
        }
    }
    let (sx, sy) = scroller.apply_scroll_snap();
    let vp = scroller.visible_scrollport(0.0, 0.0);
    assert!(
        sx.is_finite()
            && sy.is_finite()
            && scroller.scroll_x.is_finite()
            && scroller.scroll_y.is_finite()
            && vp.x.is_finite()
            && vp.y.is_finite(),
        "scroll container produced non-finite state"
    );
}

fn fuzz_css4_selectors_funcs(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let text = String::from_utf8_lossy(&raw[..raw.len().min(1024)]);

    // 1. Build a small representative DOM tree and match fuzzed CSS4 selectors.
    let mut dom = DomTree::new();
    let root = dom.add_node(DomElement::new("html").with_id("root"));
    let body = dom.add_child(root, DomElement::new("body").with_class("theme-dark"));
    let card = dom.add_child(
        body,
        DomElement::new("div")
            .with_id("card-1")
            .with_class("card")
            .with_attr("data-role", "primary")
            .with_state(ElementState {
                hover: c.next_bool(),
                focus: c.next_bool(),
                active: c.next_bool(),
                ..ElementState::default()
            }),
    );
    let btn = dom.add_child(
        card,
        DomElement::new("button")
            .with_class("cta")
            .with_attr("type", "submit"),
    );

    let sel_str = c.next_string(160);
    for candidate in [sel_str.as_str(), text.as_ref()] {
        if let Ok(sel) = Selector4::parse(candidate) {
            let _ = sel.specificity();
            let _ = sel.matches(&dom, card);
            let _ = sel.matches(&dom, btn);
        }
    }
    let _ = parse_an_plus_b(&c.next_string(32));

    // 2. CSS Nesting desugaring.
    let _ = desugar_nested_css(&text);
    let _ = desugar_nested_css_to_string(&c.next_string(192));

    // 3. CSS math functions: finite output + div-by-zero safety invariant.
    let ctx = LengthContext {
        font_size_px: f64::from(c.next_finite_f32(4.0, 64.0)),
        root_font_size_px: f64::from(c.next_finite_f32(8.0, 32.0)),
        viewport_width_px: f64::from(c.next_finite_f32(320.0, 3840.0)),
        viewport_height_px: f64::from(c.next_finite_f32(240.0, 2160.0)),
        dynamic_viewport_height_px: f64::from(c.next_finite_f32(240.0, 2160.0)),
        percentage_base_px: f64::from(c.next_finite_f32(0.0, 1280.0)),
    };
    let math_expr = c.next_string(128);
    if let Ok(v) = eval_css_math(&math_expr, &ctx) {
        assert!(v.is_finite(), "eval_css_math returned non-finite value: {}", v);
    }
    if let Ok(v) = eval_css_math(prefix(&text, 128), &ctx) {
        assert!(v.is_finite(), "eval_css_math(raw) returned non-finite value: {}", v);
    }

    // Adversarial division-by-zero checks.
    for div_zero in [
        "calc(100px / 0)",
        "calc(2rem / (5 - 5))",
        "calc(50% / (0.0 + 0))",
        "min(10px, calc(1px / 0))",
    ] {
        let res = eval_css_math(div_zero, &ctx);
        assert!(
            matches!(res, Err(MathError::DivisionByZero)),
            "div-by-zero expression `{}` must return Err(DivisionByZero), got {:?}",
            div_zero,
            res
        );
    }

    // 4. Custom properties, @property registration, and cycle-free var() resolution.
    let mut env = CustomPropertyEnv::new();
    let _ = parse_at_property(&text);
    let _ = env.register_at_property(&c.next_string(160));

    let v1 = c.next_string(64);
    let v2 = c.next_string(64);
    env.set("--fuzz-a", &v1);
    env.set("--fuzz-b", &v2);
    let _ = env.get("--fuzz-a");
    let _ = env.resolve_var(&c.next_string(96));

    // Adversarial var() cycles must terminate cleanly and return None (guaranteed-invalid).
    env.set("--cycle-self", "var(--cycle-self)");
    assert_eq!(
        env.get("--cycle-self"),
        None,
        "self-referential var() must resolve to None"
    );
    env.set("--cycle-x", "var(--cycle-y)");
    env.set("--cycle-y", "var(--cycle-z)");
    env.set("--cycle-z", "var(--cycle-x)");
    assert_eq!(
        env.get("--cycle-x"),
        None,
        "3-node cyclic var() must resolve to None"
    );
    let _ = env.resolve_var("var(--cycle-x, 12px)");

    let child_env = env.child_scope();
    let _ = child_env.get("--fuzz-a");

    // 5. Media queries and @supports.
    let media_env = MediaEnv {
        media_type: match c.next_u8() % 3 {
            0 => MediaType::All,
            1 => MediaType::Screen,
            _ => MediaType::Print,
        },
        width_px: ctx.viewport_width_px,
        height_px: ctx.viewport_height_px,
        root_font_size_px: ctx.root_font_size_px,
        color_scheme: if c.next_bool() {
            ColorScheme::Dark
        } else {
            ColorScheme::Light
        },
        reduced_motion: if c.next_bool() {
            ReducedMotion::Reduce
        } else {
            ReducedMotion::NoPreference
        },
        hover: if c.next_bool() {
            HoverCapability::Hover
        } else {
            HoverCapability::None
        },
        pointer: match c.next_u8() % 3 {
            0 => PointerCapability::None,
            1 => PointerCapability::Coarse,
            _ => PointerCapability::Fine,
        },
        dppx: f64::from(c.next_finite_f32(1.0, 3.0)),
    };
    let _ = eval_media_query(&c.next_string(128), &media_env);
    let supports = SupportsRegistry::standard();
    let _ = supports.supports_declaration(&c.next_string(32), &c.next_string(32));
}

/// Longest prefix of `s` of at most `max` bytes that ends on a char boundary.
fn prefix(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let payload = &data[1..];
    let mut cursor = ByteCursor::new(payload);

    match mode % 5 {
        0 => fuzz_html5_tree_builder(&mut cursor, payload),
        1 => fuzz_flexbox_layout(&mut cursor),
        2 => fuzz_stacking_scroll(&mut cursor),
        3 => fuzz_css4_selectors_funcs(&mut cursor, payload),
        _ => {
            fuzz_html5_tree_builder(&mut cursor, payload);
            fuzz_flexbox_layout(&mut cursor);
            fuzz_stacking_scroll(&mut cursor);
            fuzz_css4_selectors_funcs(&mut cursor, payload);
        }
    }
});
