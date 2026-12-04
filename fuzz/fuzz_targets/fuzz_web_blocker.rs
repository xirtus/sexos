// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_web::blocker::{
    extract_host, fnv1a_domain, fnv1a_lower_bytes, BlockDecision, DomainBlocker,
};
use sex_web::tab_suspend::{
    SuspendReason, TabRecord, TabState, TabSuspendConfig, TabSuspender,
};

fn split_utf8_parts(data: &[u8]) -> (&str, &str, &str) {
    let text = core::str::from_utf8(data).unwrap_or("");
    let len = text.len();
    if len == 0 {
        return ("", "", "");
    }
    let mut a = len / 3;
    while a < len && !text.is_char_boundary(a) {
        a += 1;
    }
    let mut b = (len * 2) / 3;
    while b < len && !text.is_char_boundary(b) {
        b += 1;
    }
    if b < a {
        b = a;
    }
    (&text[..a], &text[a..b], &text[b..])
}

fn fuzz_domain_blocker(data: &[u8], raw_a: &str, raw_b: &str, raw_c: &str) {
    // 1. Host extraction & hashing invariants on arbitrary / malformed inputs.
    for sample in [raw_a, raw_b, raw_c] {
        let host = extract_host(sample);
        let h1 = fnv1a_domain(sample);
        let h2 = fnv1a_lower_bytes(host.as_bytes());
        assert_eq!(h1, h2, "fnv1a_domain must match fnv1a_lower_bytes(extract_host)");

        let lower = host.to_ascii_lowercase();
        assert_eq!(
            fnv1a_lower_bytes(host.as_bytes()),
            fnv1a_lower_bytes(lower.as_bytes()),
            "FNV-1a domain hash must be ASCII case-insensitive"
        );
    }

    // 2. Exercise both an empty blocker and the default tracker ruleset.
    let mut blocker = if data[0] & 1 == 0 {
        DomainBlocker::new()
    } else {
        DomainBlocker::with_default_rules()
    };

    let candidates = [raw_a, raw_b, raw_c];
    for (idx, chunk) in data.chunks(4).take(48).enumerate() {
        let op = chunk[0] % 12;
        let target = candidates[(chunk.get(1).copied().unwrap_or(0) as usize) % candidates.len()];
        let site = candidates[(chunk.get(2).copied().unwrap_or(0) as usize) % candidates.len()];
        let with_site = (chunk.get(3).copied().unwrap_or(0) & 1) != 0;

        match op {
            0 => {
                let _ = blocker.add_rule(target);
                let host = extract_host(target);
                if !host.is_empty() && !host.starts_with('.') {
                    assert!(
                        blocker.matches_blocklist(target),
                        "added rule must match itself in blocklist"
                    );
                    // Only plain DNS names round-trip through `extract_host` after a
                    // `sub.` prefix (`:port`, `@` and IPv6 forms are cut differently).
                    let dns_name = host
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
                    let sub = format!("sub.{host}");
                    assert!(
                        !dns_name ||
                        blocker.matches_blocklist(&sub),
                        "suffix-label matching must match subdomain of added rule"
                    );
                }
            }
            1 => {
                let _ = blocker.remove_rule(target);
            }
            2 => {
                let _ = blocker.add_site_exception(site);
            }
            3 => {
                let _ = blocker.remove_site_exception(site);
            }
            4 => {
                let _ = blocker.add_domain_exception(target);
                if blocker.is_enabled() && blocker.matches_blocklist(target) {
                    let decision = blocker.check(target, with_site.then_some(site));
                    assert_eq!(
                        decision,
                        BlockDecision::AllowByException,
                        "global domain exception must override blocklist"
                    );
                }
            }
            5 => {
                let _ = blocker.remove_domain_exception(target);
            }
            6 => {
                let _ = blocker.add_scoped_exception(site, target);
            }
            7 => {
                let _ = blocker.remove_scoped_exception(site, target);
            }
            8 => {
                let enabled = (chunk.get(3).copied().unwrap_or(0) & 2) != 0;
                blocker.set_enabled(enabled);
                assert_eq!(blocker.is_enabled(), enabled);
            }
            9 => {
                let page_site = with_site.then_some(site);
                let decision = blocker.check(target, page_site);
                if !blocker.is_enabled() {
                    assert_eq!(
                        decision,
                        BlockDecision::Allow,
                        "disabled blocker must always allow"
                    );
                } else if !blocker.matches_blocklist(target) {
                    assert_eq!(
                        decision,
                        BlockDecision::Allow,
                        "non-blocklisted host must always allow"
                    );
                }
            }
            10 => {
                let _ = blocker.should_block(target, with_site.then_some(site));
            }
            _ => {
                if idx % 7 == 0 {
                    blocker.reset_stats();
                    assert_eq!(blocker.stats().checked, 0);
                    assert_eq!(blocker.stats().blocked, 0);
                    assert_eq!(blocker.stats().allowed_by_exception, 0);
                    assert_eq!(blocker.stats().blocked_permille(), 0);
                }
            }
        }

        let st = blocker.stats();
        assert!(
            st.blocked.saturating_add(st.allowed_by_exception) <= st.checked,
            "stats counters inconsistent: {st:?}"
        );
        assert!(
            st.blocked_permille() <= 1000,
            "blocked_permille out of range: {}",
            st.blocked_permille()
        );
    }
}

fn decode_u64_scaled(a: u8, b: u8, scale: u64) -> u64 {
    u64::from(u16::from_le_bytes([a, b])).saturating_mul(scale)
}

fn fuzz_tab_suspender(data: &[u8]) {
    let idle_timeout_ms = decode_u64_scaled(
        data[0],
        data.get(1).copied().unwrap_or(0),
        10,
    );
    let mem_budget_bytes = decode_u64_scaled(
        data.get(2).copied().unwrap_or(16),
        data.get(3).copied().unwrap_or(0),
        1024,
    );
    let suspended_mem_bytes = decode_u64_scaled(
        data.get(4).copied().unwrap_or(0),
        data.get(5).copied().unwrap_or(0),
        64,
    );

    let mut engine = TabSuspender::with_config(TabSuspendConfig {
        idle_timeout_ms,
        mem_budget_bytes,
        suspended_mem_bytes,
    });

    let mut now_ms: u64 = 1_000;

    for chunk in data.chunks(6).take(64) {
        let op = chunk[0] % 9;
        let id = u64::from(chunk.get(1).copied().unwrap_or(0) % 12);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let b3 = chunk.get(3).copied().unwrap_or(0);
        let b4 = chunk.get(4).copied().unwrap_or(0);
        let b5 = chunk.get(5).copied().unwrap_or(0);
        now_ms = now_ms.saturating_add(u64::from(b2) * 25);

        match op {
            0 | 1 => {
                let state = match b3 % 3 {
                    0 => TabState::Active,
                    1 => TabState::Background,
                    _ => TabState::Suspended,
                };
                let last_active_ms = now_ms.saturating_sub(u64::from(b4) * 500);
                let mem_bytes = u64::from(b5) * 4096;
                let rec = TabRecord {
                    id,
                    last_active_ms,
                    mem_bytes,
                    playing_audio: (b3 & 0x08) != 0,
                    pinned: (b3 & 0x10) != 0,
                    has_unsaved_form: (b3 & 0x20) != 0,
                    state,
                };
                engine.upsert_tab(rec);
            }
            2 => {
                let _ = engine.remove_tab(id);
            }
            3 => {
                let _ = engine.activate_tab(id, now_ms);
            }
            4 => {
                let _ = engine.wake_tab(id, now_ms, u64::from(b4) * 4096);
            }
            5 => {
                let _ = engine.set_mem_bytes(id, u64::from(b4) * 4096);
            }
            6 => {
                let flag = (b3 & 1) != 0;
                match b3 % 3 {
                    0 => {
                        let _ = engine.set_playing_audio(id, flag);
                    }
                    1 => {
                        let _ = engine.set_pinned(id, flag);
                    }
                    _ => {
                        let _ = engine.set_unsaved_form(id, flag);
                    }
                }
            }
            7 => {
                engine.set_config(TabSuspendConfig {
                    idle_timeout_ms: u64::from(b3) * 1000,
                    mem_budget_bytes: u64::from(b4) * 8192,
                    suspended_mem_bytes: u64::from(b5) * 256,
                });
            }
            _ => {
                // Snapshot pre-evaluation state to verify every invariant.
                let pre_tabs: Vec<TabRecord> = engine.tabs().to_vec();
                let cfg = engine.config();
                let decisions = engine.evaluate(now_ms);

                let mut prev_idle_key: Option<(u64, u64)> = None;
                let mut prev_mem_key: Option<(u64, u64)> = None;

                for d in &decisions {
                    let pre = pre_tabs
                        .iter()
                        .find(|t| t.id == d.tab_id)
                        .expect("decision references unknown tab");
                    assert!(
                        pre.is_suspendable(),
                        "protected or non-background tab was suspended: {pre:?}"
                    );
                    assert_eq!(pre.state, TabState::Background);
                    assert!(!pre.pinned, "pinned tab must never be suspended");
                    assert!(!pre.playing_audio, "audio tab must never be suspended");
                    assert!(
                        !pre.has_unsaved_form,
                        "dirty-form tab must never be suspended"
                    );

                    let post = engine.tab(d.tab_id).expect("suspended tab vanished");
                    assert_eq!(post.state, TabState::Suspended);
                    assert_eq!(
                        d.reclaimed_bytes,
                        pre.mem_bytes.saturating_sub(post.mem_bytes)
                    );

                    let key = (pre.last_active_ms, pre.id);
                    match d.reason {
                        SuspendReason::IdleTimeout => {
                            assert!(
                                now_ms.saturating_sub(pre.last_active_ms) > cfg.idle_timeout_ms,
                                "IdleTimeout triggered for non-idle tab"
                            );
                            if let Some(prev) = prev_idle_key {
                                assert!(key >= prev, "IdleTimeout decisions out of LRU order");
                            }
                            prev_idle_key = Some(key);
                        }
                        SuspendReason::MemoryBudget => {
                            if let Some(prev) = prev_mem_key {
                                assert!(key >= prev, "MemoryBudget decisions out of LRU order");
                            }
                            prev_mem_key = Some(key);
                        }
                    }
                }

                // Protected tabs must never have been transitioned to Suspended.
                for pre in &pre_tabs {
                    if pre.state == TabState::Active
                        || pre.pinned
                        || pre.playing_audio
                        || pre.has_unsaved_form
                    {
                        let post = engine.tab(pre.id).unwrap();
                        if pre.state != TabState::Suspended {
                            assert_ne!(
                                post.state,
                                TabState::Suspended,
                                "protected tab became suspended: pre={pre:?}, post={post:?}"
                            );
                        }
                    }
                }

                // If any suspendable background tab remains, we must be within budget
                // and no remaining suspendable tab may exceed idle_timeout_ms.
                let remaining_suspendable: Vec<&TabRecord> = engine
                    .tabs()
                    .iter()
                    .filter(|t| t.is_suspendable())
                    .collect();
                if !remaining_suspendable.is_empty() {
                    assert!(
                        engine.total_mem_bytes() <= cfg.mem_budget_bytes,
                        "suspendable tabs remain while total_mem {} > budget {}",
                        engine.total_mem_bytes(),
                        cfg.mem_budget_bytes
                    );
                    for t in remaining_suspendable {
                        assert!(
                            now_ms.saturating_sub(t.last_active_ms) <= cfg.idle_timeout_ms,
                            "idle suspendable tab was missed by evaluate()"
                        );
                    }
                }
            }
        }

        // Global accounting invariants after every step.
        let expected_suspended = engine
            .tabs()
            .iter()
            .filter(|t| t.state == TabState::Suspended)
            .count();
        assert_eq!(engine.suspended_count(), expected_suspended);
        let expected_mem = engine
            .tabs()
            .iter()
            .fold(0u64, |acc, t| acc.saturating_add(t.mem_bytes));
        assert_eq!(engine.total_mem_bytes(), expected_mem);
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 16_384 {
        return;
    }
    let (a, b, c) = split_utf8_parts(data);
    fuzz_domain_blocker(data, a, b, c);
    fuzz_tab_suspender(data);
});
