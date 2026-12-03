// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_js::generational_gc::{GcConfig, GcRef, GenGcHeap, MajorPhase};
use sex_js::string_intern::{fnv1a_64, InternedStr, StringInterner};
use sex_web::frame_scheduler::{
    clamp_refresh_hz, frame_period_us_for_hz, FramePhase, FrameScheduler, InputEventKind,
    PhaseBudgetWeights,
};
use sex_web::memory_compactor::{
    CompactorConfig, MemoryPressure, TabLifecycle, TabMemoryCompactor, TabMemoryProfile,
};

const MAX_INPUT_LEN: usize = 4096;

fn read_u16_le(data: &[u8], off: usize) -> u16 {
    let b0 = data.get(off).copied().unwrap_or(0);
    let b1 = data.get(off + 1).copied().unwrap_or(0);
    u16::from_le_bytes([b0, b1])
}

fn read_u32_le(data: &[u8], off: usize) -> u32 {
    let mut buf = [0u8; 4];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(off + i).copied().unwrap_or(0);
    }
    u32::from_le_bytes(buf)
}

fn read_u64_le(data: &[u8], off: usize) -> u64 {
    let mut buf = [0u8; 8];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(off + i).copied().unwrap_or(0);
    }
    u64::from_le_bytes(buf)
}

fn fuzz_generational_gc(data: &[u8]) {
    if data.len() < 4 {
        return;
    }

    let nursery_cap = 64 + (usize::from(read_u16_le(data, 0)) % 2048);
    let tenure_threshold = data[2] % 5; // includes 0 to exercise clamping to 1
    let large_thresh = usize::from(data[3]) * 4; // includes 0 and values > nursery_cap

    let mut heap = GenGcHeap::with_config(GcConfig {
        nursery_capacity_bytes: nursery_cap,
        tenure_threshold,
        large_object_threshold: large_thresh,
    });
    let _ = (heap.config(), heap.nursery_capacity_bytes());

    let mut handles: Vec<GcRef> = Vec::with_capacity(64);
    let mut cursor = 4usize;
    let mut ops = 0usize;

    while cursor < data.len() && ops < 64 {
        ops += 1;
        let op = data[cursor] % 16;
        cursor += 1;

        match op {
            0 => {
                // Allocate with payload slice (nursery or direct tenured).
                if handles.len() < 96 {
                    let len = usize::from(data.get(cursor).copied().unwrap_or(0)) % 160;
                    cursor = cursor.saturating_add(1);
                    let end = (cursor + len).min(data.len());
                    let payload = data.get(cursor..end).unwrap_or(&[]);
                    let r = heap.alloc(payload);
                    assert!(heap.is_alive(r));
                    assert_eq!(heap.payload(r), Some(payload));
                    handles.push(r);
                    cursor = cursor.saturating_add(len.min(16));
                }
            }
            1 => {
                // Allocate zero-initialized sized object with tag.
                if handles.len() < 96 {
                    let tag = u32::from(data.get(cursor).copied().unwrap_or(0));
                    let sz = usize::from(data.get(cursor + 1).copied().unwrap_or(0)) % 192;
                    let _ = heap.needs_minor_gc(sz);
                    let r = heap.alloc_sized(tag, sz);
                    assert!(heap.is_alive(r));
                    assert_eq!(heap.tag(r), Some(tag));
                    handles.push(r);
                }
                cursor = cursor.saturating_add(2);
            }
            2 => {
                // Allocate with tag + payload.
                if handles.len() < 96 {
                    let tag = u32::from(data.get(cursor).copied().unwrap_or(0));
                    let len = usize::from(data.get(cursor + 1).copied().unwrap_or(0)) % 96;
                    let start = cursor.saturating_add(2).min(data.len());
                    let end = (start + len).min(data.len());
                    let r = heap.alloc_with_tag(tag, &data[start..end]);
                    handles.push(r);
                }
                cursor = cursor.saturating_add(4);
            }
            3 => {
                // Add GC root.
                if !handles.is_empty() {
                    let idx = usize::from(data.get(cursor).copied().unwrap_or(0)) % handles.len();
                    heap.add_root(handles[idx]);
                }
                cursor = cursor.saturating_add(1);
            }
            4 => {
                // Remove GC root.
                if !handles.is_empty() {
                    let idx = usize::from(data.get(cursor).copied().unwrap_or(0)) % handles.len();
                    heap.remove_root(handles[idx]);
                }
                cursor = cursor.saturating_add(1);
            }
            5 => {
                // Add directed edge parent -> child (triggers write barrier).
                if !handles.is_empty() {
                    let p = handles[usize::from(data.get(cursor).copied().unwrap_or(0)) % handles.len()];
                    let c = handles[usize::from(data.get(cursor + 1).copied().unwrap_or(0)) % handles.len()];
                    let _ = heap.add_edge(p, c);
                }
                cursor = cursor.saturating_add(2);
            }
            6 => {
                // Replace children with a small list.
                if !handles.is_empty() {
                    let p = handles[usize::from(data.get(cursor).copied().unwrap_or(0)) % handles.len()];
                    let count = usize::from(data.get(cursor + 1).copied().unwrap_or(0) % 4);
                    let mut children = Vec::with_capacity(count);
                    for k in 0..count {
                        let pick = usize::from(data.get(cursor + 2 + k).copied().unwrap_or(k as u8)) % handles.len();
                        children.push(handles[pick]);
                    }
                    let _ = heap.set_children(p, children);
                }
                cursor = cursor.saturating_add(6);
            }
            7 => {
                // Remove edge / clear edges.
                if !handles.is_empty() {
                    let p = handles[usize::from(data.get(cursor).copied().unwrap_or(0)) % handles.len()];
                    let c = handles[usize::from(data.get(cursor + 1).copied().unwrap_or(0)) % handles.len()];
                    if (data.get(cursor + 2).copied().unwrap_or(0) & 1) == 0 {
                        let _ = heap.remove_edge(p, c);
                    } else {
                        heap.clear_edges(p);
                    }
                }
                cursor = cursor.saturating_add(3);
            }
            8 => {
                // Explicit write barrier call (including potentially dead/stale refs).
                if !handles.is_empty() {
                    let p = handles[usize::from(data.get(cursor).copied().unwrap_or(0)) % handles.len()];
                    let c = handles[usize::from(data.get(cursor + 1).copied().unwrap_or(0)) % handles.len()];
                    heap.write_barrier(p, c);
                }
                cursor = cursor.saturating_add(2);
            }
            9 => {
                // Minor GC (with or without transient extra roots).
                let mode = data.get(cursor).copied().unwrap_or(0) & 1;
                if mode == 0 || handles.is_empty() {
                    heap.minor_gc();
                } else {
                    let r = handles[usize::from(data.get(cursor + 1).copied().unwrap_or(0)) % handles.len()];
                    heap.minor_gc_with_roots(&[r]);
                }
                cursor = cursor.saturating_add(2);
            }
            10 => {
                // Start incremental major GC (with or without extra roots).
                let mode = data.get(cursor).copied().unwrap_or(0) & 1;
                if mode == 0 || handles.is_empty() {
                    heap.start_major_gc();
                } else {
                    let r = handles[usize::from(data.get(cursor + 1).copied().unwrap_or(0)) % handles.len()];
                    heap.start_major_gc_with_roots(&[r]);
                }
                cursor = cursor.saturating_add(2);
            }
            11 => {
                // Incremental mark step.
                let budget = usize::from(data.get(cursor).copied().unwrap_or(1) % 16);
                let _ = heap.step_mark(budget);
                cursor = cursor.saturating_add(1);
            }
            12 => {
                // Incremental sweep step.
                let budget = usize::from(data.get(cursor).copied().unwrap_or(1) % 16);
                let _ = heap.step_sweep(budget);
                cursor = cursor.saturating_add(1);
            }
            13 => {
                // Unified incremental major GC step.
                let budget = usize::from(data.get(cursor).copied().unwrap_or(1) % 16) + 1;
                let _ = heap.step_major_gc(budget);
                cursor = cursor.saturating_add(1);
            }
            14 => {
                // Inspect metadata on an arbitrary handle (live or stale).
                if !handles.is_empty() {
                    let r = handles[usize::from(data.get(cursor).copied().unwrap_or(0)) % handles.len()];
                    let _ = (
                        r.index(),
                        r.epoch(),
                        heap.is_alive(r),
                        heap.generation(r),
                        heap.color(r),
                        heap.age(r),
                        heap.tag(r),
                        heap.size_bytes(r),
                        heap.payload(r),
                        heap.children(r),
                    );
                }
                cursor = cursor.saturating_add(1);
            }
            _ => {
                // Check heap-wide invariants and telemetry.
                assert_eq!(
                    heap.live_object_count(),
                    heap.nursery_object_count() + heap.tenured_object_count()
                );
                let _ = (
                    heap.nursery_used_bytes(),
                    heap.remembered_set_len(),
                    heap.gray_stack_len(),
                    heap.major_phase(),
                    heap.roots().len(),
                    heap.stats(),
                );
            }
        }
    }

    // Complete any in-progress major GC cycle cleanly in bounded steps.
    if heap.major_phase() == MajorPhase::Idle {
        heap.start_major_gc();
    }
    for _ in 0..64 {
        if heap.step_major_gc(16) {
            break;
        }
    }
    assert_eq!(
        heap.live_object_count(),
        heap.nursery_object_count() + heap.tenured_object_count()
    );
}

fn fuzz_string_interner(data: &[u8]) {
    if data.is_empty() {
        return;
    }

    let initial_cap = usize::from(data[0]) % 64;
    let mut interner = StringInterner::with_capacity(initial_cap);
    let mut dynamic_ids: Vec<InternedStr> = Vec::with_capacity(64);
    let mut pinned_ids: Vec<(InternedStr, String)> = Vec::with_capacity(16);

    let mut cursor = 1usize;
    let mut ops = 0usize;

    while cursor < data.len() && ops < 64 {
        ops += 1;
        let op = data[cursor] % 8;
        cursor += 1;

        match op {
            0 | 1 => {
                // Intern dynamic string.
                let slen = usize::from(data.get(cursor).copied().unwrap_or(0)) % 32;
                cursor = cursor.saturating_add(1);
                let end = (cursor + slen).min(data.len());
                let slice = data.get(cursor..end).unwrap_or(&[]);
                let s = String::from_utf8_lossy(slice);
                let _ = fnv1a_64(s.as_bytes());
                let id = interner.intern(&s);
                assert_eq!(interner.resolve(id), Some(s.as_ref()));
                assert_eq!(interner.lookup(&s), Some(id));
                if dynamic_ids.len() < 96 {
                    dynamic_ids.push(id);
                }
                cursor = cursor.saturating_add(slen.min(8));
            }
            2 => {
                // Intern pinned string.
                if pinned_ids.len() < 16 {
                    let slen = usize::from(data.get(cursor).copied().unwrap_or(0)) % 24;
                    cursor = cursor.saturating_add(1);
                    let end = (cursor + slen).min(data.len());
                    let slice = data.get(cursor..end).unwrap_or(&[]);
                    let s = String::from_utf8_lossy(slice).into_owned();
                    let id = interner.intern_pinned(&s);
                    assert!(interner.is_pinned(id));
                    assert_eq!(interner.resolve(id), Some(s.as_str()));
                    pinned_ids.push((id, s));
                    cursor = cursor.saturating_add(slen.min(8));
                }
            }
            3 => {
                // Clear marks.
                interner.clear_marks();
            }
            4 => {
                // Mark a dynamic handle or arbitrary out-of-bounds handle.
                if !dynamic_ids.is_empty() && (data.get(cursor).copied().unwrap_or(0) & 3) != 0 {
                    let idx = usize::from(data.get(cursor).copied().unwrap_or(0)) % dynamic_ids.len();
                    let _ = interner.mark(dynamic_ids[idx]);
                } else {
                    let bogus = InternedStr(u32::from(data.get(cursor).copied().unwrap_or(255)) + 10_000);
                    assert!(!interner.mark(bogus));
                    assert_eq!(interner.resolve(bogus), None);
                }
                cursor = cursor.saturating_add(1);
            }
            5 => {
                // Sweep unmarked dynamic strings; pinned strings must always survive.
                let _ = interner.sweep_unmarked();
                for (pid, expected) in &pinned_ids {
                    assert!(interner.is_pinned(*pid));
                    assert_eq!(interner.resolve(*pid), Some(expected.as_str()));
                }
            }
            6 => {
                // LRU evict dynamic strings down to max_dynamic.
                let max_dyn = usize::from(data.get(cursor).copied().unwrap_or(0)) % 16;
                let _ = interner.evict_lru(max_dyn);
                assert!(interner.dynamic_len() <= max_dyn);
                for (pid, expected) in &pinned_ids {
                    assert_eq!(interner.resolve(*pid), Some(expected.as_str()));
                }
                cursor = cursor.saturating_add(1);
            }
            _ => {
                // Lookup arbitrary string and inspect stats.
                let slen = usize::from(data.get(cursor).copied().unwrap_or(0)) % 16;
                let start = cursor.saturating_add(1).min(data.len());
                let end = (start + slen).min(data.len());
                let s = String::from_utf8_lossy(&data[start..end]);
                if let Some(found) = interner.lookup(&s) {
                    assert_eq!(interner.resolve(found), Some(s.as_ref()));
                    let _ = (found.raw(), found.index());
                }
                let st = interner.stats();
                assert_eq!(interner.len(), st.live_strings);
                assert_eq!(interner.is_empty(), st.live_strings == 0);
                assert_eq!(interner.pinned_len(), st.pinned_strings);
                assert!(st.dedup_hit_rate_bps() <= 10_000);
                cursor = cursor.saturating_add(2);
            }
        }
    }
}

fn decode_input_kind(b: u8) -> InputEventKind {
    match b % 7 {
        0 => InputEventKind::PointerMove,
        1 => InputEventKind::PointerDown,
        2 => InputEventKind::PointerUp,
        3 => InputEventKind::Wheel,
        4 => InputEventKind::KeyDown,
        5 => InputEventKind::KeyUp,
        _ => InputEventKind::Touch,
    }
}

fn fuzz_frame_scheduler(data: &[u8]) {
    if data.len() < 7 {
        return;
    }

    let hz = read_u16_le(data, 0);
    let _ = (clamp_refresh_hz(hz), frame_period_us_for_hz(hz));
    let weights = PhaseBudgetWeights {
        input_pct: data[2],
        timers_microtasks_pct: data[3],
        raf_pct: data[4],
        style_layout_paint_pct: data[5],
        idle_reserve_pct: data[6],
    };
    let mut sched = FrameScheduler::with_weights(hz, weights);
    assert!((60..=360).contains(&sched.refresh_hz()));

    let mut now_us: u64 = 1_000;
    let mut raf_ids: Vec<u64> = Vec::with_capacity(32);
    let mut idle_ids: Vec<u64> = Vec::with_capacity(32);

    let mut cursor = 7usize;
    let mut ops = 0usize;

    while cursor < data.len() && ops < 64 {
        ops += 1;
        let op = data[cursor] % 14;
        cursor += 1;

        let step = u64::from(read_u16_le(data, cursor));
        now_us = now_us.saturating_add(step % 20_000);

        match op {
            0 => {
                // Change display refresh rate dynamically.
                let new_hz = read_u16_le(data, cursor);
                let clamped = sched.set_refresh_hz(new_hz);
                assert!((60..=360).contains(&clamped));
                let budgets = sched.phase_budgets();
                let _ = (
                    budgets.for_phase(FramePhase::Input),
                    budgets.for_phase(FramePhase::AnimationFrames),
                    budgets.cumulative_offset_us(FramePhase::StyleLayoutPaint),
                );
                cursor = cursor.saturating_add(2);
            }
            1 => {
                // Enqueue high-priority input (also preempts if in Idle phase).
                let kind = decode_input_kind(data.get(cursor).copied().unwrap_or(0));
                let _ = sched.enqueue_input(kind, now_us);
                cursor = cursor.saturating_add(1);
            }
            2 => {
                // Schedule rAF (uncoalesced or coalesced).
                if raf_ids.len() < 48 {
                    let tag = u64::from(data.get(cursor).copied().unwrap_or(0));
                    let coalesce = (data.get(cursor + 1).copied().unwrap_or(0) & 1) != 0;
                    let id = if coalesce {
                        let key = u64::from(data.get(cursor + 2).copied().unwrap_or(0) % 8);
                        sched.request_animation_frame_coalesced(tag, key, now_us)
                    } else {
                        sched.request_animation_frame(tag, now_us)
                    };
                    raf_ids.push(id);
                }
                cursor = cursor.saturating_add(3);
            }
            3 => {
                // Cancel a rAF callback.
                if !raf_ids.is_empty() {
                    let idx = usize::from(data.get(cursor).copied().unwrap_or(0)) % raf_ids.len();
                    let _ = sched.cancel_animation_frame(raf_ids[idx]);
                }
                cursor = cursor.saturating_add(1);
            }
            4 => {
                // Schedule requestIdleCallback (with or without timeout).
                if idle_ids.len() < 48 {
                    let tag = u64::from(data.get(cursor).copied().unwrap_or(0));
                    let timeout_ms = if (data.get(cursor + 1).copied().unwrap_or(0) & 1) != 0 {
                        Some(u64::from(data.get(cursor + 2).copied().unwrap_or(0) % 50))
                    } else {
                        None
                    };
                    let id = sched.request_idle_callback(tag, timeout_ms, now_us);
                    idle_ids.push(id);
                }
                cursor = cursor.saturating_add(3);
            }
            5 => {
                // Cancel an idle callback.
                if !idle_ids.is_empty() {
                    let idx = usize::from(data.get(cursor).copied().unwrap_or(0)) % idle_ids.len();
                    let _ = sched.cancel_idle_callback(idle_ids[idx]);
                }
                cursor = cursor.saturating_add(1);
            }
            6 => {
                // Begin frame.
                let _ = sched.begin_frame(now_us);
                let _ = (
                    sched.current_phase(),
                    sched.frame_deadline_us(),
                    sched.phase_deadline_us(FramePhase::Idle),
                    sched.remaining_frame_us(now_us),
                );
            }
            7 => {
                // Phase 1: Input.
                let dur = u64::from(data.get(cursor).copied().unwrap_or(0)) * 4;
                let _ = sched.run_input_phase(now_us, dur);
                cursor = cursor.saturating_add(1);
            }
            8 => {
                // Phase 2: Timers and microtasks.
                let dur = u64::from(data.get(cursor).copied().unwrap_or(0)) * 4;
                sched.record_timers_and_microtasks(dur);
                cursor = cursor.saturating_add(1);
            }
            9 => {
                // Phase 3: rAF execution.
                let cost = u64::from(data.get(cursor).copied().unwrap_or(1) % 64);
                let _ = sched.run_animation_frames(|_cb| cost);
                cursor = cursor.saturating_add(1);
            }
            10 => {
                // Phase 4: Style/Layout/Paint.
                let dur = u64::from(data.get(cursor).copied().unwrap_or(0)) * 8;
                sched.record_style_layout_paint(dur);
                cursor = cursor.saturating_add(1);
            }
            11 => {
                // Phase 5: Idle phase (convenience runner).
                let cost = u64::from(data.get(cursor).copied().unwrap_or(10) % 200) + 1;
                let outcome = sched.run_idle_phase(now_us, |_cb, deadline| {
                    let _ = (deadline.time_remaining_us(now_us), deadline.is_exhausted(now_us));
                    cost
                });
                let _ = (
                    outcome.executed.len(),
                    outcome.preempted_by_input,
                    outcome.deadline_exhausted,
                    outcome.remaining_us,
                );
                cursor = cursor.saturating_add(1);
            }
            12 => {
                // Phase 5: Manual idle step + interleaved input preemption.
                if let Some((_cb, deadline)) = sched.next_idle_callback(now_us) {
                    let _ = deadline.time_remaining_us(now_us);
                    sched.record_idle_callback_done(50, deadline.did_timeout);
                }
                let _ = sched.should_yield_for_input();
            }
            _ => {
                // End frame and inspect report + telemetry.
                if let Some(report) = sched.end_frame(now_us) {
                    let _ = report.phase_timings.total_recorded_us();
                }
                let t = sched.telemetry();
                let _ = (
                    t.avg_frame_us(),
                    t.jank_rate_permille(),
                    sched.pending_raf_count(),
                    sched.pending_idle_count(),
                    sched.pending_input_count(),
                    sched.frame_period_us(),
                );
            }
        }
    }

    let _ = sched.end_frame(now_us);
}

fn decode_pressure(b: u8) -> MemoryPressure {
    match b % 3 {
        0 => MemoryPressure::Nominal,
        1 => MemoryPressure::Warning,
        _ => MemoryPressure::Critical,
    }
}

fn decode_lifecycle(b: u8) -> TabLifecycle {
    match b % 4 {
        0 => TabLifecycle::Active,
        1 => TabLifecycle::Background,
        2 => TabLifecycle::Frozen,
        _ => TabLifecycle::Discarded,
    }
}

fn fuzz_memory_compactor(data: &[u8]) {
    if data.len() < 8 {
        return;
    }

    let target = u64::from(read_u16_le(data, 0)) * 1024;
    let warn = target.saturating_add(u64::from(data[2]) * 2048);
    let crit = warn.saturating_add(u64::from(data[3]) * 2048);
    let config = CompactorConfig {
        target_rss_bytes: target,
        warning_watermark_bytes: warn,
        critical_watermark_bytes: crit,
        l2_shrink_percent_warning: data[4], // arbitrary 0..=255
        l3_freeze_reclaim_percent: data[5], // arbitrary 0..=255
        max_audit_entries: usize::from(data[6]) % 48,
    };

    let mut compactor = TabMemoryCompactor::new(config);
    let mut now_ms = 1_000u64;
    let mut cursor = 7usize;
    let mut ops = 0usize;

    while cursor < data.len() && ops < 48 {
        ops += 1;
        let op = data[cursor] % 7;
        cursor += 1;
        now_ms = now_ms.saturating_add(100);

        match op {
            0 | 1 => {
                // Upsert a tab profile with arbitrary flags and memory buckets.
                let tab_id = u64::from(data.get(cursor).copied().unwrap_or(0) % 16);
                let flags = data.get(cursor + 1).copied().unwrap_or(0);
                let last_active = u64::from(read_u16_le(data, cursor + 2));
                let mut tab = if (flags & 0x01) != 0 {
                    TabMemoryProfile::active(tab_id, last_active)
                } else {
                    TabMemoryProfile::background(tab_id, last_active)
                };
                tab.lifecycle = decode_lifecycle(flags >> 1);
                tab.pinned = (flags & 0x08) != 0;
                tab.playing_audio = (flags & 0x10) != 0;
                tab.playing_media = (flags & 0x20) != 0;
                tab.has_unsaved_form = (flags & 0x40) != 0;
                tab.offscreen_image_bytes = u64::from(data.get(cursor + 4).copied().unwrap_or(0)) * 512;
                tab.font_glyph_cache_bytes = u64::from(data.get(cursor + 5).copied().unwrap_or(0)) * 256;
                tab.js_cache_bytes = u64::from(data.get(cursor + 6).copied().unwrap_or(0)) * 512;
                tab.css_cache_bytes = u64::from(data.get(cursor + 7).copied().unwrap_or(0)) * 256;
                tab.bfcache_bytes = u64::from(data.get(cursor + 8).copied().unwrap_or(0)) * 1024;
                tab.dom_and_heap_bytes = u64::from(data.get(cursor + 9).copied().unwrap_or(0)) * 2048;
                tab.stub_bytes = u64::from(data.get(cursor + 10).copied().unwrap_or(0)) * 64;
                let _ = (tab.total_rss_bytes(), tab.is_protected_from_l3());
                compactor.upsert_tab(tab);
                cursor = cursor.saturating_add(11);
            }
            2 => {
                // Set global shared L1 caches.
                let img = u64::from(read_u16_le(data, cursor)) * 256;
                let font = u64::from(read_u16_le(data, cursor + 2)) * 256;
                compactor.set_global_caches(img, font);
                cursor = cursor.saturating_add(4);
            }
            3 => {
                // Remove a tab.
                let tab_id = u64::from(data.get(cursor).copied().unwrap_or(0) % 16);
                let _ = compactor.remove_tab(tab_id);
                cursor = cursor.saturating_add(1);
            }
            4 => {
                // Run explicit compaction at Nominal / Warning / Critical pressure.
                let pressure = decode_pressure(data.get(cursor).copied().unwrap_or(0));
                let protected_before: Vec<u64> = compactor
                    .tabs()
                    .iter()
                    .filter(|t| {
                        t.is_protected_from_l3()
                            && !matches!(t.lifecycle, TabLifecycle::Frozen | TabLifecycle::Discarded)
                    })
                    .map(|t| t.tab_id)
                    .collect();
                let report = compactor.compact(pressure, now_ms);
                assert!(report.rss_after_bytes <= report.rss_before_bytes);
                assert!(compactor.audit_log_len() <= compactor.config().max_audit_entries);
                for pid in protected_before {
                    if let Some(t) = compactor.tab(pid) {
                        assert!(!matches!(
                            t.lifecycle,
                            TabLifecycle::Frozen | TabLifecycle::Discarded
                        ));
                    }
                }
                cursor = cursor.saturating_add(1);
            }
            5 => {
                // Enforce watermark automatically via recommend_pressure().
                let _ = compactor.recommend_pressure();
                let report = compactor.enforce_watermark(now_ms);
                assert!(report.rss_after_bytes <= report.rss_before_bytes);
            }
            _ => {
                // Dynamically update config (including shrinking max_audit_entries) and inspect audit log.
                let mut cfg = compactor.config();
                cfg.target_rss_bytes = u64::from(read_u32_le(data, cursor) % 1_048_576);
                cfg.max_audit_entries = usize::from(data.get(cursor + 4).copied().unwrap_or(8)) % 32;
                compactor.set_config(cfg);
                assert!(compactor.audit_log_len() <= cfg.max_audit_entries);
                let _ = (
                    compactor.total_rss_bytes(),
                    compactor.stats(),
                    compactor.audit_log().count(),
                    read_u64_le(data, cursor),
                );
                cursor = cursor.saturating_add(5);
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    fuzz_generational_gc(data);
    fuzz_string_interner(data);
    fuzz_frame_scheduler(data);
    fuzz_memory_compactor(data);
});
