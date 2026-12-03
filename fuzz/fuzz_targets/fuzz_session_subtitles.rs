// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use std::collections::HashSet;

use libfuzzer_sys::fuzz_target;
use sex_web::session_tabs::{
    decode_session, encode_session, GroupColor, GroupId, SessionTabError, TabId, TabSession,
    MAX_CLOSED,
};
use splicy::subtitles::{
    format_srt_timecode, format_vtt_timecode, parse_timecode, QaIssue, QaIssueKind, SubtitleCue,
    SubtitleTrack, DEFAULT_MAX_CPS,
};

const MAX_INPUT_LEN: usize = 4096;

const ALL_COLORS: [GroupColor; 9] = [
    GroupColor::Blue,
    GroupColor::Red,
    GroupColor::Yellow,
    GroupColor::Green,
    GroupColor::Pink,
    GroupColor::Purple,
    GroupColor::Cyan,
    GroupColor::Orange,
    GroupColor::Grey,
];

fn read_u64_le(data: &[u8], offset: usize) -> u64 {
    let mut buf = [0u8; 8];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(offset + i).copied().unwrap_or(0);
    }
    u64::from_le_bytes(buf)
}

fn read_i32_le(data: &[u8], offset: usize) -> i32 {
    let mut buf = [0u8; 4];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(offset + i).copied().unwrap_or(0);
    }
    i32::from_le_bytes(buf)
}

fn make_tricky_string(seed: &[u8], prefix: &str) -> String {
    let mut out = String::from(prefix);
    for &b in seed.iter().take(12) {
        match b % 16 {
            0 => out.push('\t'),
            1 => out.push('\n'),
            2 => out.push('\r'),
            3 => out.push('\\'),
            4 => out.push_str("\\t"),
            5 => out.push_str("\\n"),
            6 => out.push(' '),
            7 => out.push('-'),
            8 => out.push('/'),
            9 => out.push('é'),
            _ => out.push((b'a' + (b % 26)) as char),
        }
    }
    out
}

fn make_cue_text(seed: &[u8], idx: usize) -> String {
    // Sanitized single- or two-line cue text (no "\n\n" or leading/trailing '\n')
    // so both SRT and WebVTT round-trips remain unambiguous.
    let mut out = String::new();
    let len = (seed.first().copied().unwrap_or(4) as usize % 36) + 1;
    for i in 0..len {
        let b = seed.get(i % seed.len().max(1)).copied().unwrap_or(b'a');
        match b % 20 {
            0 if i > 0 && i + 1 < len && !out.ends_with('\n') => out.push('\n'),
            1 => out.push_str("<i>"),
            2 => out.push_str("</i>"),
            3 => out.push(' '),
            _ => out.push((b'a' + ((b.wrapping_add(idx as u8)) % 26)) as char),
        }
    }
    if out.ends_with('\n') {
        out.push('x');
    }
    out
}

fn assert_session_basic_invariants(session: &TabSession) {
    assert!(
        session.closed_tabs().len() <= MAX_CLOSED,
        "closed tab stack exceeded MAX_CLOSED ({}): {}",
        MAX_CLOSED,
        session.closed_tabs().len()
    );

    for tab in session.tabs() {
        if let Some(gid) = tab.group_id {
            assert!(
                session.group(gid).is_some(),
                "open tab {} references missing group {}",
                tab.id,
                gid
            );
        }
    }

    if let Some(active) = session.active_tab() {
        assert!(
            session.tab(active).is_some(),
            "active_tab {} does not exist in open tabs",
            active
        );
    }

    // Verify visible_tabs() against independent linear oracle.
    let expected_visible: Vec<TabId> = session
        .tabs()
        .iter()
        .filter(|t| match t.group_id {
            None => true,
            Some(gid) => session.group(gid).map_or(true, |g| !g.collapsed),
        })
        .map(|t| t.id)
        .collect();
    let actual_visible: Vec<TabId> = session.visible_tabs().iter().map(|t| t.id).collect();
    assert_eq!(
        actual_visible, expected_visible,
        "visible_tabs diverged from oracle"
    );

    // Verify tabs_in_group() against linear filter oracle.
    for group in session.groups() {
        let expected_in_group: Vec<TabId> = session
            .tabs()
            .iter()
            .filter(|t| t.group_id == Some(group.id))
            .map(|t| t.id)
            .collect();
        let actual_in_group: Vec<TabId> = session
            .tabs_in_group(group.id)
            .iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(
            actual_in_group, expected_in_group,
            "tabs_in_group({}) diverged from oracle",
            group.id
        );
    }
}

fn assert_session_strict_invariants(session: &TabSession) {
    assert_session_basic_invariants(session);

    let mut tab_ids = HashSet::with_capacity(session.tabs().len());
    for tab in session.tabs() {
        assert!(
            tab_ids.insert(tab.id),
            "duplicate open tab id {}",
            tab.id
        );
    }

    let mut group_ids = HashSet::with_capacity(session.groups().len());
    for group in session.groups() {
        assert!(
            group_ids.insert(group.id),
            "duplicate group id {}",
            group.id
        );
    }
}

fn assert_session_round_trip(session: &TabSession) {
    let encoded = encode_session(session);
    assert_eq!(encoded, session.encode_session());
    let decoded = decode_session(&encoded)
        .expect("encode_session output must always decode cleanly");
    assert_eq!(
        &decoded, session,
        "decode_session(encode_session(s)) diverged from original session"
    );
    let reencoded = decoded.encode_session();
    assert_eq!(
        reencoded, encoded,
        "session serialization is not idempotent"
    );
}

fn fuzz_raw_session(data: &[u8]) {
    let lossy = String::from_utf8_lossy(data);
    if let Ok(decoded) = TabSession::decode_session(&lossy) {
        assert_session_basic_invariants(&decoded);
        assert_session_round_trip(&decoded);
    }
    if let Ok(utf8) = std::str::from_utf8(data) {
        if let Ok(decoded) = decode_session(utf8) {
            assert_session_basic_invariants(&decoded);
            assert_session_round_trip(&decoded);
        }
    }
}

fn fuzz_session_lifecycle(data: &[u8]) {
    // Check all GroupColor round-trips.
    for &color in &ALL_COLORS {
        assert_eq!(GroupColor::parse(color.as_str()), Some(color));
        assert_eq!(color.argb() >> 24, 0xFF);
    }
    assert_eq!(GroupColor::parse("gray"), Some(GroupColor::Grey));

    let mut session = TabSession::new();
    let mut cursor = 0usize;
    let max_ops = 128usize;

    for step in 0..max_ops {
        if cursor >= data.len() {
            break;
        }
        let op = data[cursor] % 11;
        cursor += 1;
        let arg0 = data.get(cursor).copied().unwrap_or(0);
        let arg1 = data.get(cursor + 1).copied().unwrap_or(0);
        let slice_end = (cursor + 6).min(data.len());
        let text_seed = &data[cursor.min(data.len())..slice_end];

        match op {
            0 => {
                // open_tab
                if session.tabs().len() < 80 {
                    let url = make_tricky_string(text_seed, "https://sexos.dev/");
                    let title = make_tricky_string(text_seed, "Tab ");
                    let id = session.open_tab(url, title);
                    assert_eq!(session.active_tab(), Some(id));
                    assert!(session.tab(id).is_some());
                }
                cursor = cursor.saturating_add(2);
            }
            1 => {
                // create_group
                if session.groups().len() < 24 {
                    let color = ALL_COLORS[(arg0 as usize) % ALL_COLORS.len()];
                    let name = make_tricky_string(text_seed, "Grp ");
                    let gid = session.create_group(name, color);
                    let g = session.group(gid).expect("created group must exist");
                    assert!(!g.collapsed);
                    assert_eq!(g.color, color);
                }
                cursor = cursor.saturating_add(2);
            }
            2 => {
                // assign_tab (valid or invalid)
                let target_tab: Option<TabId> = if !session.tabs().is_empty() && (arg0 & 1) == 0 {
                    Some(session.tabs()[(arg0 as usize >> 1) % session.tabs().len()].id)
                } else {
                    Some(u64::from(arg0) + 10_000)
                };
                let target_group: Option<GroupId> = if (arg1 % 3) == 0 {
                    None
                } else if !session.groups().is_empty() && (arg1 % 3) == 1 {
                    Some(session.groups()[(arg1 as usize) % session.groups().len()].id)
                } else {
                    Some(u64::from(arg1) + 10_000)
                };

                if let Some(tid) = target_tab {
                    let tab_exists = session.tab(tid).is_some();
                    let group_ok = target_group
                        .map_or(true, |gid| session.group(gid).is_some());
                    let res = session.assign_tab(tid, target_group);
                    if !group_ok {
                        assert_eq!(
                            res,
                            Err(SessionTabError::GroupNotFound(target_group.unwrap()))
                        );
                    } else if !tab_exists {
                        assert_eq!(res, Err(SessionTabError::TabNotFound(tid)));
                    } else {
                        assert_eq!(res, Ok(()));
                        assert_eq!(session.tab(tid).unwrap().group_id, target_group);
                    }
                }
                cursor = cursor.saturating_add(2);
            }
            3 => {
                // toggle_collapse
                if !session.groups().is_empty() && (arg0 & 1) == 0 {
                    let gid = session.groups()[(arg0 as usize >> 1) % session.groups().len()].id;
                    let was_collapsed = session.group(gid).unwrap().collapsed;
                    let now_collapsed = session
                        .toggle_collapse(gid)
                        .expect("existing group must toggle");
                    assert_eq!(now_collapsed, !was_collapsed);
                    assert_eq!(session.group(gid).unwrap().collapsed, now_collapsed);
                } else {
                    let missing = u64::from(arg0) + 20_000;
                    assert_eq!(
                        session.toggle_collapse(missing),
                        Err(SessionTabError::GroupNotFound(missing))
                    );
                }
                cursor = cursor.saturating_add(1);
            }
            4 => {
                // close_tab
                if !session.tabs().is_empty() {
                    let idx = (arg0 as usize) % session.tabs().len();
                    let tid = session.tabs()[idx].id;
                    let expected_url = session.tabs()[idx].url.clone();
                    let expected_title = session.tabs()[idx].title.clone();
                    let expected_scroll = session.tabs()[idx].scroll_y;
                    let expected_group = session.tabs()[idx].group_id;
                    let prev_closed_len = session.closed_tabs().len();

                    let closed = session.close_tab(tid).expect("existing tab must close");
                    assert_eq!(closed.id, tid);
                    assert_eq!(closed.index, idx);
                    assert_eq!(closed.url, expected_url);
                    assert_eq!(closed.title, expected_title);
                    assert_eq!(closed.scroll_y, expected_scroll);
                    assert_eq!(closed.group_id, expected_group);
                    assert!(session.tab(tid).is_none());
                    assert_eq!(
                        session.closed_tabs().len(),
                        (prev_closed_len + 1).min(MAX_CLOSED)
                    );
                    assert_eq!(session.closed_tabs().back(), Some(&closed));
                }
                cursor = cursor.saturating_add(1);
            }
            5 => {
                // reopen_last_closed
                let prev_tabs_len = session.tabs().len();
                let top = session.closed_tabs().back().cloned();
                let reopened = session.reopen_last_closed();
                match top {
                    None => assert_eq!(reopened, None),
                    Some(snapshot) => {
                        let new_id = reopened.expect("non-empty closed stack must reopen");
                        assert_eq!(session.tabs().len(), prev_tabs_len + 1);
                        assert_eq!(session.active_tab(), Some(new_id));
                        let expected_pos = snapshot.index.min(prev_tabs_len);
                        let restored = &session.tabs()[expected_pos];
                        assert_eq!(restored.id, new_id);
                        assert_eq!(restored.url, snapshot.url);
                        assert_eq!(restored.title, snapshot.title);
                        assert_eq!(restored.scroll_y, snapshot.scroll_y);
                        let expected_group = snapshot
                            .group_id
                            .filter(|&gid| session.group(gid).is_some());
                        assert_eq!(restored.group_id, expected_group);
                    }
                }
                cursor = cursor.saturating_add(1);
            }
            6 => {
                // set_scroll_y
                if !session.tabs().is_empty() {
                    let tid = session.tabs()[(arg0 as usize) % session.tabs().len()].id;
                    let scroll = read_i32_le(data, cursor + 1);
                    session.set_scroll_y(tid, scroll).unwrap();
                    assert_eq!(session.tab(tid).unwrap().scroll_y, scroll);
                }
                cursor = cursor.saturating_add(5);
            }
            7 => {
                // navigate_tab
                if !session.tabs().is_empty() {
                    let tid = session.tabs()[(arg0 as usize) % session.tabs().len()].id;
                    let url = make_tricky_string(text_seed, "https://nav.example/");
                    let title = make_tricky_string(text_seed, "Nav ");
                    session.navigate_tab(tid, url.clone(), title.clone()).unwrap();
                    let t = session.tab(tid).unwrap();
                    assert_eq!(t.url, url);
                    assert_eq!(t.title, title);
                    assert_eq!(t.scroll_y, 0);
                }
                cursor = cursor.saturating_add(2);
            }
            8 => {
                // set_active
                if !session.tabs().is_empty() && (arg0 & 1) == 0 {
                    let tid = session.tabs()[(arg0 as usize >> 1) % session.tabs().len()].id;
                    session.set_active(tid).unwrap();
                    assert_eq!(session.active_tab(), Some(tid));
                } else {
                    let missing = u64::from(arg0) + 30_000;
                    assert_eq!(
                        session.set_active(missing),
                        Err(SessionTabError::TabNotFound(missing))
                    );
                }
                cursor = cursor.saturating_add(1);
            }
            9 => {
                // rename_group & recolor_group
                if !session.groups().is_empty() {
                    let gid = session.groups()[(arg0 as usize) % session.groups().len()].id;
                    let name = make_tricky_string(text_seed, "Renamed ");
                    let color = ALL_COLORS[(arg1 as usize) % ALL_COLORS.len()];
                    session.rename_group(gid, name.clone()).unwrap();
                    session.recolor_group(gid, color).unwrap();
                    let g = session.group(gid).unwrap();
                    assert_eq!(g.name, name);
                    assert_eq!(g.color, color);
                }
                cursor = cursor.saturating_add(2);
            }
            _ => {
                // ungroup
                if !session.groups().is_empty() {
                    let gid = session.groups()[(arg0 as usize) % session.groups().len()].id;
                    let expected_count = session.tabs_in_group(gid).len();
                    let ungrouped = session.ungroup(gid).unwrap();
                    assert_eq!(ungrouped, expected_count);
                    assert!(session.group(gid).is_none());
                    assert!(session.tabs_in_group(gid).is_empty());
                }
                cursor = cursor.saturating_add(1);
            }
        }

        if step % 8 == 0 {
            assert_session_strict_invariants(&session);
        }
    }

    assert_session_strict_invariants(&session);
    assert_session_round_trip(&session);

    // Explicit MAX_CLOSED = 32 eviction and LIFO reopen invariant stress check.
    let extra = (data[0] as usize % 12) + 1;
    let total = MAX_CLOSED + extra;
    let mut stress = TabSession::new();
    let mut opened_ids = Vec::with_capacity(total);
    for i in 0..total {
        let id = stress.open_tab(
            format!("https://tab.example/{i}"),
            format!("Tab {i}"),
        );
        stress.set_scroll_y(id, (i as i32) * 17).unwrap();
        opened_ids.push(id);
    }
    for (idx, &id) in opened_ids.iter().enumerate() {
        stress.close_tab(id).unwrap();
        assert_eq!(stress.closed_tabs().len(), (idx + 1).min(MAX_CLOSED));
    }
    assert_eq!(stress.closed_tabs().len(), MAX_CLOSED);
    assert!(stress.tabs().is_empty());
    assert_eq!(stress.active_tab(), None);
    assert_session_round_trip(&stress);

    // Reopen all MAX_CLOSED entries in strict LIFO order.
    let mut reopened = Vec::with_capacity(MAX_CLOSED);
    while let Some(id) = stress.reopen_last_closed() {
        reopened.push(id);
    }
    assert_eq!(reopened.len(), MAX_CLOSED);
    let expected_lifo: Vec<TabId> = opened_ids[total - MAX_CLOSED..].iter().rev().copied().collect();
    assert_eq!(reopened, expected_lifo);
    assert_eq!(stress.reopen_last_closed(), None);
    assert_session_strict_invariants(&stress);
    assert_session_round_trip(&stress);
}

fn assert_track_sorted_and_valid(track: &SubtitleTrack) {
    for window in track.cues().windows(2) {
        let a = &window[0];
        let b = &window[1];
        assert!(
            (a.start_ms, a.end_ms) <= (b.start_ms, b.end_ms),
            "track cues are not sorted: {:?} > {:?}",
            (a.start_ms, a.end_ms),
            (b.start_ms, b.end_ms)
        );
    }
    for cue in track.cues() {
        assert!(
            cue.start_ms <= cue.end_ms,
            "cue end_ms {} precedes start_ms {}",
            cue.end_ms,
            cue.start_ms
        );
    }
}

fn assert_active_cues_matches_linear_oracle(track: &SubtitleTrack, sample_times: &[u64]) {
    let mut query_times: Vec<u64> = Vec::with_capacity(sample_times.len() + track.len() * 6 + 2);
    query_times.push(0);
    query_times.push(u64::MAX);
    query_times.extend_from_slice(sample_times);

    for cue in track.cues().iter().take(32) {
        query_times.push(cue.start_ms.saturating_sub(1));
        query_times.push(cue.start_ms);
        query_times.push(cue.start_ms.saturating_add(1));
        query_times.push(cue.end_ms.saturating_sub(1));
        query_times.push(cue.end_ms);
        query_times.push(cue.end_ms.saturating_add(1));
        let mid = cue.start_ms + (cue.end_ms - cue.start_ms) / 2;
        query_times.push(mid);
    }

    for t in query_times {
        let fast = track.active_cues_at(t);
        let oracle: Vec<&SubtitleCue> = track
            .cues()
            .iter()
            .filter(|c| c.start_ms <= t && t < c.end_ms)
            .collect();
        assert_eq!(
            fast, oracle,
            "active_cues_at({}) diverged from linear scan oracle",
            t
        );
    }
}

fn assert_qa_matches_oracle(track: &SubtitleTrack, max_cps: u32) {
    let actual = if max_cps == DEFAULT_MAX_CPS {
        track.qa_check()
    } else {
        track.qa_check_with_limit(max_cps)
    };

    let mut expected = Vec::new();
    let cues = track.cues();
    for (i, cue) in cues.iter().enumerate() {
        let dur = cue.duration_ms();
        let chars = cue.visible_char_count();
        if dur == 0 {
            expected.push(QaIssue {
                cue_index: i,
                kind: QaIssueKind::ZeroDuration,
            });
        } else if (chars as u128) * 1000 > (max_cps as u128) * (dur as u128) {
            expected.push(QaIssue {
                cue_index: i,
                kind: QaIssueKind::ReadingSpeedTooFast {
                    cps_x100: cue.cps_x100().unwrap_or(0),
                    limit_cps: max_cps,
                    char_count: chars,
                    duration_ms: dur,
                },
            });
        }

        for (j, other) in cues.iter().enumerate().skip(i + 1) {
            if other.start_ms < cue.end_ms {
                let overlap_ms = cue.end_ms.min(other.end_ms).saturating_sub(other.start_ms);
                if overlap_ms > 0 {
                    expected.push(QaIssue {
                        cue_index: i,
                        kind: QaIssueKind::OverlappingCue {
                            other_index: j,
                            overlap_ms,
                        },
                    });
                }
            }
        }
    }

    assert_eq!(
        actual, expected,
        "qa_check_with_limit({}) diverged from oracle",
        max_cps
    );
}

fn shift_clamped_oracle(ms: u64, delta_ms: i64) -> u64 {
    let shifted = (ms as i128) + (delta_ms as i128);
    if shifted <= 0 {
        0
    } else if shifted > u64::MAX as i128 {
        u64::MAX
    } else {
        shifted as u64
    }
}

fn fuzz_raw_subtitles(data: &[u8]) {
    let lossy = String::from_utf8_lossy(data);
    let _ = parse_timecode(&lossy);

    if let Ok(track) = SubtitleTrack::parse_srt(&lossy) {
        assert_track_sorted_and_valid(&track);
        let exported = track.to_srt();
        let reparsed = SubtitleTrack::parse_srt(&exported)
            .expect("to_srt() output from parsed track must reparse");
        assert_eq!(reparsed, track, "SRT parse -> to_srt -> parse round-trip mismatch");
        assert_eq!(reparsed.to_srt(), exported, "to_srt is not idempotent");
        if track.len() <= 128 {
            assert_active_cues_matches_linear_oracle(&track, &[]);
            assert_qa_matches_oracle(&track, DEFAULT_MAX_CPS);
        }
    }

    if let Ok(track) = SubtitleTrack::parse_vtt(&lossy) {
        assert_track_sorted_and_valid(&track);
        let exported = track.to_vtt();
        let reparsed = SubtitleTrack::parse_vtt(&exported)
            .expect("to_vtt() output from parsed track must reparse");
        assert_eq!(reparsed.len(), track.len());
        for (a, b) in track.cues().iter().zip(reparsed.cues().iter()) {
            assert_eq!(a.start_ms, b.start_ms);
            assert_eq!(a.end_ms, b.end_ms);
            assert_eq!(a.text, b.text);
            assert_eq!(a.settings, b.settings);
            if a.id.as_deref().is_some_and(|s| !s.is_empty()) {
                assert_eq!(a.id, b.id);
            }
        }
        // Second round-trip is strictly idempotent.
        let exported2 = reparsed.to_vtt();
        let reparsed2 = SubtitleTrack::parse_vtt(&exported2)
            .expect("second to_vtt() round-trip must succeed");
        assert_eq!(reparsed2, reparsed, "WebVTT second round-trip diverged");
        if track.len() <= 128 {
            assert_active_cues_matches_linear_oracle(&track, &[]);
            assert_qa_matches_oracle(&track, DEFAULT_MAX_CPS);
        }
    }
}

fn fuzz_structured_subtitles(data: &[u8]) {
    // Timecode round-trip on boundary & fuzz values.
    let fuzz_ms = read_u64_le(data, 0);
    for ms in [0u64, 1, 999, 1_000, 59_999, 3_599_999, 360_000_000, fuzz_ms, u64::MAX] {
        assert_eq!(parse_timecode(&format_srt_timecode(ms)), Some(ms));
        assert_eq!(parse_timecode(&format_vtt_timecode(ms)), Some(ms));
    }

    let num_cues = (data[0] as usize % 48) + 1;
    let mut cues = Vec::with_capacity(num_cues);
    let mut cursor = 1usize;

    for i in 0..num_cues {
        if cursor + 4 > data.len() {
            break;
        }
        // Mix small realistic timestamps (inducing overlaps) with occasional large timestamps.
        let start_ms = if (data[cursor] & 7) == 0 {
            read_u64_le(data, cursor) & 0x000F_FFFF_FFFF
        } else {
            u64::from(u16::from_le_bytes([
                data[cursor],
                data.get(cursor + 1).copied().unwrap_or(0),
            ]))
        };
        let dur_tag = data.get(cursor + 2).copied().unwrap_or(0);
        let dur_ms = if dur_tag == 0 {
            0u64 // exercise ZeroDuration QA path
        } else {
            u64::from(dur_tag) * 25
        };
        let end_ms = start_ms.saturating_add(dur_ms);
        let text_slice = &data[cursor..data.len().min(cursor + 10)];
        let text = make_cue_text(text_slice, i);

        let mut cue = SubtitleCue::new(start_ms, end_ms, text);
        if (dur_tag & 1) == 0 {
            cue.id = Some(format!("cue-{i}"));
        }
        if (dur_tag & 2) == 0 {
            cue.settings = Some(String::from("align:start position:10%"));
        }
        cues.push(cue);
        cursor += 4;
    }

    // Build half with from_cues and insert the rest incrementally via add_cue.
    let split = cues.len() / 2;
    let mut track = SubtitleTrack::from_cues(cues[..split].to_vec());
    for cue in cues[split..].iter().cloned() {
        track.add_cue(cue);
    }

    assert_track_sorted_and_valid(&track);

    // Round-trip SRT (ignoring VTT-only id/settings).
    let srt = track.to_srt();
    let srt_reparsed = SubtitleTrack::parse_srt(&srt)
        .expect("structured track to_srt() must reparse");
    assert_eq!(srt_reparsed.len(), track.len());
    for (a, b) in track.cues().iter().zip(srt_reparsed.cues().iter()) {
        assert_eq!(a.start_ms, b.start_ms);
        assert_eq!(a.end_ms, b.end_ms);
        assert_eq!(a.text, b.text);
    }

    // Round-trip WebVTT (preserving id and settings).
    let vtt = track.to_vtt();
    let vtt_reparsed = SubtitleTrack::parse_vtt(&vtt)
        .expect("structured track to_vtt() must reparse");
    assert_eq!(vtt_reparsed, track, "structured WebVTT round-trip mismatch");

    // Verify O(log N) active_cues_at against linear scan oracle.
    let mut sample_times = Vec::with_capacity(8);
    for k in 0..8 {
        sample_times.push(read_u64_le(data, k * 3));
    }
    assert_active_cues_matches_linear_oracle(&track, &sample_times);

    // Verify QA check oracle for default and fuzz limits.
    assert_qa_matches_oracle(&track, DEFAULT_MAX_CPS);
    let fuzz_limit = u32::from(data.get(1).copied().unwrap_or(15));
    assert_qa_matches_oracle(&track, fuzz_limit);
    assert_qa_matches_oracle(&track, 0);

    // Verify shift_all with fuzz delta, negative clamp-to-0 delta, and i64::MIN / i64::MAX.
    let fuzz_delta = read_u64_le(data, data.len().saturating_sub(8)) as i64;
    for delta in [fuzz_delta, -50_000i64, i64::MIN, i64::MAX] {
        let mut shifted = track.clone();
        let mut expected_ranges: Vec<(u64, u64)> = shifted
            .cues()
            .iter()
            .map(|c| {
                let s = shift_clamped_oracle(c.start_ms, delta);
                let e = shift_clamped_oracle(c.end_ms, delta).max(s);
                (s, e)
            })
            .collect();
        expected_ranges.sort_unstable();

        shifted.shift_all(delta);
        assert_track_sorted_and_valid(&shifted);

        let actual_ranges: Vec<(u64, u64)> = shifted
            .cues()
            .iter()
            .map(|c| (c.start_ms, c.end_ms))
            .collect();
        assert_eq!(
            actual_ranges, expected_ranges,
            "shift_all({}) diverged from clamped oracle",
            delta
        );

        assert_active_cues_matches_linear_oracle(&shifted, &sample_times);
        assert_qa_matches_oracle(&shifted, DEFAULT_MAX_CPS);
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }
    let bounded = &data[..data.len().min(MAX_INPUT_LEN)];
    fuzz_raw_session(bounded);
    fuzz_session_lifecycle(bounded);
    fuzz_raw_subtitles(bounded);
    fuzz_structured_subtitles(bounded);
});
