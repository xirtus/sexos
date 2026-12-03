// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use libfuzzer_sys::fuzz_target;
use sex_font::webfont_woff2::{
    decode_255_uint16, decode_uint_base128, RegistryConfig, WebFontRegistry, WoffContainer,
    WoffError, MAX_SFNT_BYTES, MAX_WOFF_TABLES, SFNT_FLAVOR_TRUETYPE, WOFF1_MAGIC, WOFF2_MAGIC,
};
use sex_html::editing_forms::{
    is_safe_href, is_valid_email, is_valid_url, sanitize_pasted_html, CaretMovement,
    EditableDocument, FormControl, FormElement, ImeSession, InlineFormat, InputControl, InputKind,
    Select, SelectOption, Textarea,
};
use sex_html::observers_raf::{
    IntersectionObserver, IntersectionObserverInit, PaintKind, PerformanceEntryType,
    PerformanceObserverOptions, PerformanceTimeline, RafScheduler, Rect as ObsRect,
    ResizeDeliveryOutcome, ResizeObserver, ResizeObserverBoxOptions, ResizeObserverSize,
    RootMargin, TargetBoxGeometry,
};
use sex_web::accessibility_ime::{
    AriaLive, CandidateList, CaretAnchorRect, ElementKind, FocusManager, FocusModality,
    FocusableNode, ImeCandidate, ImeCandidateBridge, LiveRegionAnnouncer, LiveRegionConfig,
    LiveRegionId, PopupSize, ViewportSize,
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

    fn next_u16(&mut self) -> u16 {
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_i16(&mut self) -> i16 {
        i16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_finite_f32(&mut self, min: f32, max: f32) -> f32 {
        let t = f32::from(self.next_u16()) / f32::from(u16::MAX);
        min + t * (max - min)
    }

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let avail = self.data.len().saturating_sub(self.pos);
        let len = (self.next_u8() as usize).min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }

    fn next_string(&mut self, max_len: usize) -> String {
        String::from_utf8_lossy(self.next_bytes(max_len)).into_owned()
    }
}

fn assert_no_dangerous_href_attrs(sanitized_lower: &str) {
    let mut rest = sanitized_lower;
    while let Some(idx) = rest.find("href=\"") {
        let after = &rest[idx + 6..];
        let val_end = after.find('"').unwrap_or(after.len());
        let href_val = &after[..val_end];
        assert!(
            !href_val.contains("javascript:")
                && !href_val.contains("vbscript:")
                && !href_val.contains("data:"),
            "sanitize_pasted_html emitted dangerous href attribute: {:?}",
            href_val
        );
        rest = &after[val_end..];
    }
}

fn fuzz_editing_forms(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let raw_html = String::from_utf8_lossy(&raw[..raw.len().min(1536)]);

    // 1. Fuzz sanitize_pasted_html on arbitrary input and verify XSS invariants.
    let sanitized = sanitize_pasted_html(&raw_html);
    let sanitized_lower = sanitized.to_ascii_lowercase();
    assert!(
        !sanitized_lower.contains("<script"),
        "sanitize_pasted_html must NEVER emit <script: {:?}",
        sanitized
    );
    assert!(
        !sanitized_lower.contains("<iframe"),
        "sanitize_pasted_html must NEVER emit <iframe: {:?}",
        sanitized
    );
    assert_no_dangerous_href_attrs(&sanitized_lower);

    // 2. Adversarial payloads combining fuzzed fragments with <script> and javascript: hrefs.
    let frag = c.next_string(48).replace("javascript:", "safe:").replace("JAVASCRIPT:", "safe:");
    let adversarial_cases = [
        format!("<ScRiPt>alert(1)</sCrIpT><b>{}</b>", frag),
        format!("<a href=\"javascript:alert(1)\">{}</a>", frag),
        format!("<a href=\"  \tJaVaScRiPt:void(0)\">{}</a>", frag),
        format!("<a href=\"&#106;avascript:alert(1)\">{}</a>", frag),
        format!("<p onclick=\"javascript:alert(1)\"><script src=x></script>{}</p>", frag),
    ];
    for payload in &adversarial_cases {
        let out = sanitize_pasted_html(payload);
        let out_lower = out.to_ascii_lowercase();
        assert!(
            !out_lower.contains("<script") && !out_lower.contains("javascript:"),
            "sanitize_pasted_html leaked script/javascript on {:?} -> {:?}",
            payload,
            out
        );
    }

    let url_candidate = c.next_string(96);
    let _ = is_safe_href(&url_candidate);
    assert!(!is_safe_href("javascript:alert(1)"));
    assert!(!is_safe_href("  \nJaVaScRiPt:void(0)"));
    assert!(!is_safe_href("&#x6a;avascript:1"));

    // 3. Fuzz EditableDocument + ImeSession editing operations.
    let mut doc = EditableDocument::from_text(c.next_string(64));
    doc.set_max_undo_depth(8 + usize::from(c.next_u8() % 32));
    let mut ime = ImeSession::new();
    let ops = usize::from(c.next_u8() % 12);
    for _ in 0..ops {
        match c.next_u8() % 11 {
            0 => doc.insert_text(&c.next_string(24)),
            1 => {
                let _ = doc.delete_backward();
            }
            2 => {
                let _ = doc.delete_forward();
            }
            3 => {
                let a = usize::from(c.next_u8());
                let f = usize::from(c.next_u8());
                doc.set_selection(a, f);
            }
            4 => {
                let mv = match c.next_u8() % 6 {
                    0 => CaretMovement::Left,
                    1 => CaretMovement::Right,
                    2 => CaretMovement::WordLeft,
                    3 => CaretMovement::WordRight,
                    4 => CaretMovement::LineStart,
                    _ => CaretMovement::LineEnd,
                };
                doc.move_caret(mv, c.next_bool());
            }
            5 => {
                let fmt = match c.next_u8() % 4 {
                    0 => InlineFormat::Bold,
                    1 => InlineFormat::Italic,
                    2 => InlineFormat::Underline,
                    _ => InlineFormat::Code,
                };
                let _ = doc.toggle_inline_format(fmt);
            }
            6 => {
                let pasted = doc.paste_html(&c.next_string(96));
                let pasted_lower = pasted.to_ascii_lowercase();
                assert!(!pasted_lower.contains("<script"));
                assert_no_dangerous_href_attrs(&pasted_lower);
            }
            7 => {
                let _ = doc.undo();
            }
            8 => {
                let _ = doc.redo();
            }
            9 => {
                ime.composition_start(&mut doc);
                ime.composition_update(&mut doc, &c.next_string(16), None);
                if c.next_bool() {
                    ime.composition_end(&mut doc, &c.next_string(16));
                } else {
                    ime.composition_cancel(&mut doc);
                }
            }
            _ => {
                let _ = doc.to_html();
                let _ = doc.selected_text();
            }
        }
    }

    // 4. Fuzz HTML5 constraint validation & FormData serialization.
    let email_val = c.next_string(48);
    let url_val = c.next_string(48);
    let _ = is_valid_email(&email_val);
    let _ = is_valid_url(&url_val);

    let mut form = FormElement::new();
    let kind = match c.next_u8() % 6 {
        0 => InputKind::Text,
        1 => InputKind::Email,
        2 => InputKind::Url,
        3 => InputKind::Number,
        4 => InputKind::Checkbox,
        _ => InputKind::Radio,
    };
    let input = InputControl::new(kind, "field_a")
        .with_value(email_val)
        .with_required(c.next_bool())
        .with_checked(c.next_bool())
        .with_minlength(usize::from(c.next_u8() % 8))
        .with_maxlength(8 + usize::from(c.next_u8() % 32));
    form.add_control(FormControl::Input(input));

    let ta = Textarea::new("bio")
        .with_value(url_val)
        .with_required(c.next_bool());
    form.add_control(FormControl::Textarea(ta));

    let mut sel = Select::new("choice")
        .with_required(c.next_bool())
        .with_option(SelectOption::new("a", "Alpha").with_selected(c.next_bool()))
        .with_option(SelectOption::new("b", "Beta").with_selected(c.next_bool()));
    let _ = sel.select_index(usize::from(c.next_u8() % 3));
    form.add_control(FormControl::Select(sel));

    let _ = form.check_validity();
    let _ = form.invalid_controls();
    let _ = form.form_data();
    form.reset();
}

fn fuzz_observers_raf(c: &mut ByteCursor<'_>) {
    // 1. ResizeObserver: depth-ordered delivery + adversarial loop-limit safety.
    let mut ro = ResizeObserver::new();
    let count = 2 + usize::from(c.next_u8() % 8);
    let mut sizes: BTreeMap<u64, TargetBoxGeometry> = BTreeMap::new();
    for i in 0..count {
        let id = i as u64 + 1;
        let depth = usize::from(c.next_u8() % 6);
        let box_opt = match c.next_u8() % 3 {
            0 => ResizeObserverBoxOptions::ContentBox,
            1 => ResizeObserverBoxOptions::BorderBox,
            _ => ResizeObserverBoxOptions::DevicePixelContentBox,
        };
        ro.observe(id, depth, box_opt);
        let w = c.next_finite_f32(0.0, 1200.0);
        let h = c.next_finite_f32(0.0, 900.0);
        sizes.insert(
            id,
            TargetBoxGeometry::from_boxes(
                ResizeObserverSize::new(w + 4.0, h + 4.0),
                ResizeObserverSize::new(w, h),
                2.0,
            ),
        );
    }

    let sizes = RefCell::new(sizes);
    let mutate_id = u64::from(c.next_u8() % (count as u8)) + 1;
    let mut bump = 1.0f32;
    let outcome = ro.deliver_loop(
        |id| sizes.borrow().get(&id).copied(),
        |entries| {
            if !entries.is_empty() {
                if let Some(geom) = sizes.borrow_mut().get_mut(&mutate_id) {
                    geom.content_box_size.inline_size += bump;
                    geom.border_box_size.inline_size += bump;
                    geom.device_pixel_content_box_size.inline_size += bump * 2.0;
                    bump += 1.0;
                }
            }
        },
    );
    match outcome {
        ResizeDeliveryOutcome::Completed { iterations, .. } => {
            assert!(
                iterations <= count + 2,
                "ResizeObserver exceeded bounded iterations: {}",
                iterations
            );
        }
        ResizeDeliveryOutcome::LoopLimitExceeded(err) => {
            assert!(
                !err.skipped_targets.is_empty() && err.iterations <= count + 2,
                "ResizeObserver LoopLimitExceeded must report skipped targets cleanly"
            );
        }
    }

    // Explicit adversarial ancestor-resize loop test: child at depth 3 resizes ancestor at depth 1.
    let mut adv_ro = ResizeObserver::new();
    adv_ro.observe(10, 1, ResizeObserverBoxOptions::ContentBox);
    adv_ro.observe(20, 3, ResizeObserverBoxOptions::ContentBox);
    let adv_w10 = Cell::new(100.0f32);
    let adv_w20 = 50.0f32;
    let adv_outcome = adv_ro.deliver_loop(
        |id| match id {
            10 => {
                let w = adv_w10.get();
                Some(TargetBoxGeometry::from_boxes(
                    ResizeObserverSize::new(w, 20.0),
                    ResizeObserverSize::new(w, 20.0),
                    1.0,
                ))
            }
            20 => Some(TargetBoxGeometry::from_boxes(
                ResizeObserverSize::new(adv_w20, 20.0),
                ResizeObserverSize::new(adv_w20, 20.0),
                1.0,
            )),
            _ => None,
        },
        |_entries| {
            adv_w10.set(adv_w10.get() + 10.0);
        },
    );
    assert!(
        matches!(adv_outcome, ResizeDeliveryOutcome::LoopLimitExceeded(_)),
        "resizing an ancestor in ResizeObserver callback MUST halt with LoopLimitExceeded"
    );

    // 2. IntersectionObserver.
    let root = ObsRect::new(0.0, 0.0, 1280.0, 720.0);
    let init = IntersectionObserverInit::new(root)
        .with_root_margin(RootMargin::uniform(c.next_finite_f32(-40.0, 80.0)))
        .with_thresholds(vec![0.0, 0.5, 1.0]);
    let mut io = IntersectionObserver::new(init);
    let mut rects = BTreeMap::new();
    for i in 1..=4u64 {
        io.observe(i);
        rects.insert(
            i,
            ObsRect::new(
                c.next_finite_f32(-200.0, 1400.0),
                c.next_finite_f32(-200.0, 900.0),
                c.next_finite_f32(0.0, 300.0),
                c.next_finite_f32(0.0, 300.0),
            ),
        );
    }
    let _ = io.update(16.6, &rects);
    let _ = io.take_records();
    let _ = io.deliver(|_batch| {});
    io.disconnect();

    // 3. PerformanceTimeline & RafScheduler.
    let mut timeline = PerformanceTimeline::with_capacity(8 + usize::from(c.next_u8() % 24));
    let obs_id = timeline.observe(
        PerformanceObserverOptions::new(vec![
            PerformanceEntryType::Mark,
            PerformanceEntryType::Measure,
            PerformanceEntryType::Paint,
            PerformanceEntryType::LongTask,
        ])
        .with_buffered(c.next_bool()),
    );
    timeline.mark("start", 1.0);
    timeline.mark("end", 12.5);
    let _ = timeline.measure("span", Some("start"), Some("end"), 12.5);
    let _ = timeline.record_paint(PaintKind::FirstContentfulPaint, 14.0);
    let _ = timeline.record_task("script", 15.0, f64::from(c.next_finite_f32(0.0, 120.0)), "self");
    let _ = timeline.take_records(obs_id);
    let _ = timeline.get_entries();

    let hz = f64::from(c.next_finite_f32(0.0, 360.0));
    let mut raf = RafScheduler::with_refresh_rate(hz);
    let id1 = raf.request_animation_frame(|_ts, sched| {
        let _ = sched.request_animation_frame(|_, _| {});
    });
    let id2 = raf.request_animation_frame(|_, _| {});
    if c.next_bool() {
        let _ = raf.cancel_animation_frame(id1);
    } else {
        let _ = raf.cancel_animation_frame(id2);
    }
    let _ = raf.step_next_vsync();
    let _ = raf.step_vsync(8.333);
}

fn fuzz_webfont_woff2(c: &mut ByteCursor<'_>, raw: &[u8]) {
    // 1. Varint decoders.
    let _ = decode_uint_base128(raw);
    let _ = decode_255_uint16(raw);

    // 2. Parse raw bytes as WOFF1 / WOFF2 and verify anti-SFNT-bomb cap on any Ok container.
    if let Ok(container) = WoffContainer::parse(raw) {
        assert!(
            container.total_sfnt_size <= MAX_SFNT_BYTES,
            "WoffContainer::parse exceeded MAX_SFNT_BYTES: {}",
            container.total_sfnt_size
        );
        assert!(
            container.num_tables <= MAX_WOFF_TABLES,
            "WoffContainer::parse exceeded MAX_WOFF_TABLES: {}",
            container.num_tables
        );
        assert_eq!(container.tables.len(), container.num_tables as usize);
        let _ = container.has_required_sfnt_tables();
        let _ = container.find_table(b"head");
    }
    let _ = WoffContainer::parse_woff1(raw);
    let _ = WoffContainer::parse_woff2(raw);

    // 3. Adversarial anti-SFNT-bomb check for both WOFF1 and WOFF2 headers.
    let bomb_size = MAX_SFNT_BYTES.saturating_add(1 + u32::from(c.next_u8()));

    let mut woff1_bomb = [0u8; 44];
    woff1_bomb[0..4].copy_from_slice(&WOFF1_MAGIC.to_be_bytes());
    woff1_bomb[4..8].copy_from_slice(&SFNT_FLAVOR_TRUETYPE.to_be_bytes());
    woff1_bomb[8..12].copy_from_slice(&44u32.to_be_bytes());
    woff1_bomb[12..14].copy_from_slice(&1u16.to_be_bytes());
    woff1_bomb[14..16].copy_from_slice(&0u16.to_be_bytes());
    woff1_bomb[16..20].copy_from_slice(&bomb_size.to_be_bytes());
    assert!(
        matches!(
            WoffContainer::parse(&woff1_bomb),
            Err(WoffError::SfntBombDetected { .. })
        ),
        "WOFF1 header with total_sfnt_size={} > MAX_SFNT_BYTES must fail with SfntBombDetected",
        bomb_size
    );

    let mut woff2_bomb = [0u8; 48];
    woff2_bomb[0..4].copy_from_slice(&WOFF2_MAGIC.to_be_bytes());
    woff2_bomb[4..8].copy_from_slice(&SFNT_FLAVOR_TRUETYPE.to_be_bytes());
    woff2_bomb[8..12].copy_from_slice(&48u32.to_be_bytes());
    woff2_bomb[12..14].copy_from_slice(&1u16.to_be_bytes());
    woff2_bomb[14..16].copy_from_slice(&0u16.to_be_bytes());
    woff2_bomb[16..20].copy_from_slice(&bomb_size.to_be_bytes());
    woff2_bomb[20..24].copy_from_slice(&16u32.to_be_bytes());
    assert!(
        matches!(
            WoffContainer::parse(&woff2_bomb),
            Err(WoffError::SfntBombDetected { .. })
        ),
        "WOFF2 header with total_sfnt_size={} > MAX_SFNT_BYTES must fail with SfntBombDetected",
        bomb_size
    );

    // 4. WebFontRegistry @font-face CSS parsing + payload commit.
    let css = String::from_utf8_lossy(&raw[..raw.len().min(1024)]);
    let mut registry = WebFontRegistry::new(RegistryConfig::default());
    let ids = registry.register_css("https://kaleidoscope.sexos.local", &css);
    if let Some(&first_id) = ids.first() {
        let _ = registry.begin_load(first_id, 100);
        let _ = registry.commit_woff_payload(first_id, raw.to_vec(), 200);
    }
    let _ = registry.resolve(
        "https://kaleidoscope.sexos.local",
        "Geist",
        400,
        false,
        'A' as u32,
        250,
    );
    let _ = registry.stats();
    let _ = registry.evict_origin("https://kaleidoscope.sexos.local");
}

fn fuzz_accessibility_ime(c: &mut ByteCursor<'_>) {
    // 1. LiveRegionAnnouncer queue-bound & politeness preemption.
    let max_q = 1 + usize::from(c.next_u8() % 16);
    let mut announcer = LiveRegionAnnouncer::new(max_q, 250);
    let reg_count = 1 + usize::from(c.next_u8() % 4);
    for i in 0..reg_count {
        let politeness = match c.next_u8() % 3 {
            0 => AriaLive::Off,
            1 => AriaLive::Polite,
            _ => AriaLive::Assertive,
        };
        announcer.register_region(LiveRegionConfig::new(
            LiveRegionId(i as u64 + 1),
            politeness,
            c.next_bool(),
        ));
    }
    let updates = usize::from(c.next_u8() % 12);
    for step in 0..updates {
        let id = LiveRegionId((u64::from(c.next_u8()) % reg_count as u64) + 1);
        let text = c.next_string(48);
        let _ = announcer.update_region(id, &text, step as u64 * 100);
        assert!(
            announcer.pending_len() <= announcer.max_queue_depth(),
            "LiveRegionAnnouncer exceeded max_queue_depth"
        );
    }
    let _ = announcer.next_announcement();
    let _ = announcer.drain_announcements();
    let _ = announcer.stats();

    // 2. FocusManager tab order, focus-visible ring, and focus traps.
    let mut fm = FocusManager::new();
    let node_count = 1 + usize::from(c.next_u8() % 10);
    for idx in 0..node_count {
        let id = idx as u64 + 1;
        let kind = match c.next_u8() % 8 {
            0 => ElementKind::Generic,
            1 => ElementKind::Button,
            2 => ElementKind::Link,
            3 => ElementKind::TextInput,
            4 => ElementKind::CheckboxOrRadio,
            5 => ElementKind::Select,
            6 => ElementKind::CustomFocusable,
            _ => ElementKind::Dialog,
        };
        let tabindex = i32::from(c.next_i16() % 5) - 1;
        let mut node = FocusableNode::new(id, idx, kind, tabindex)
            .with_disabled(c.next_bool() && c.next_bool())
            .with_hidden(c.next_bool() && c.next_bool())
            .with_inert(c.next_bool() && c.next_bool());
        if idx > 0 && c.next_bool() {
            let parent = (u64::from(c.next_u8()) % (idx as u64)) + 1;
            node = node.with_parent(parent);
        }
        fm.upsert_node(node);
    }
    let _ = fm.tab_order();
    let _ = fm.tab_next();
    let _ = fm.tab_prev();
    let modality = match c.next_u8() % 3 {
        0 => FocusModality::Keyboard,
        1 => FocusModality::Pointer,
        _ => FocusModality::Programmatic,
    };
    let target_id = (u64::from(c.next_u8()) % node_count as u64) + 1;
    let _ = fm.focus_node(target_id, modality);
    let _ = fm.push_focus_trap(1, None);
    let _ = fm.tab_next();
    let _ = fm.pop_focus_trap();
    fm.clear_focus();

    // 3. ImeCandidateBridge composition, candidate paging, and popup rect clamping.
    let vp_w = i32::from(c.next_u16() % 3840).max(1);
    let vp_h = i32::from(c.next_u16() % 2160).max(1);
    let pop_w = i32::from(c.next_u16() % 600).max(1);
    let pop_h = i32::from(c.next_u16() % 400).max(1);
    let mut bridge = ImeCandidateBridge::new(
        ViewportSize::new(vp_w, vp_h),
        PopupSize::new(pop_w, pop_h),
    );
    let caret = CaretAnchorRect::new(
        i32::from(c.next_i16() % 2000),
        i32::from(c.next_i16() % 1500),
        i32::from(c.next_u8() % 16),
        1 + i32::from(c.next_u8() % 48),
    );
    bridge.start_composition(caret);
    let preedit = c.next_string(32);
    let cursor_utf8 = usize::from(c.next_u8());
    bridge.update_preedit(preedit, cursor_utf8);

    let cand_count = usize::from(c.next_u8() % 12);
    let mut cands = Vec::with_capacity(cand_count);
    for _ in 0..cand_count {
        cands.push(ImeCandidate::with_annotation(c.next_string(16), c.next_string(8)));
    }
    bridge.set_candidates(CandidateList::new(cands, 1 + usize::from(c.next_u8() % 9)));
    let _ = bridge.next_candidate();
    let _ = bridge.prev_candidate();
    let _ = bridge.compute_popup_rect();
    if c.next_bool() {
        let _ = bridge.commit_selected();
    } else {
        bridge.cancel_composition();
    }
    let _ = bridge.drain_events();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let payload = &data[1..];
    let mut cursor = ByteCursor::new(payload);

    match mode % 5 {
        0 => fuzz_editing_forms(&mut cursor, payload),
        1 => fuzz_observers_raf(&mut cursor),
        2 => fuzz_webfont_woff2(&mut cursor, payload),
        3 => fuzz_accessibility_ime(&mut cursor),
        _ => {
            fuzz_editing_forms(&mut cursor, payload);
            fuzz_observers_raf(&mut cursor);
            fuzz_webfont_woff2(&mut cursor, payload);
            fuzz_accessibility_ime(&mut cursor);
        }
    }
});
