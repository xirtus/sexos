// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use std::cell::RefCell;
use std::rc::Rc;

use libfuzzer_sys::fuzz_target;
use sex_js::promise_microtask::{
    AsyncPoll, AsyncTaskRunner, Promise, PromiseId, PromiseRuntime, PromiseState, PromiseValue,
    ReactionResult,
};
use sex_js::regexp_engine::{RegExp, RegExpFlags};

const MAX_INPUT_LEN: usize = 4096;
const MAX_PATTERN_LEN: usize = 96;
const MAX_HAYSTACK_LEN: usize = 256;
const MAX_REPLACEMENT_LEN: usize = 48;

fn read_u16_le(data: &[u8], off: usize) -> u16 {
    let b0 = data.get(off).copied().unwrap_or(0);
    let b1 = data.get(off + 1).copied().unwrap_or(0);
    u16::from_le_bytes([b0, b1])
}

fn read_i64_le(data: &[u8], off: usize) -> i64 {
    let mut buf = [0u8; 8];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(off + i).copied().unwrap_or(0);
    }
    i64::from_le_bytes(buf)
}

fn fuzz_regexp_engine(data: &[u8]) {
    if data.len() < 4 {
        return;
    }

    // Split bytes into flags, pattern, haystack, and replacement (all bounded).
    let flags_byte = data[0];
    let pat_len = (usize::from(data[1]) % MAX_PATTERN_LEN).min(data.len().saturating_sub(4));
    let hay_len = (usize::from(data[2]) % MAX_HAYSTACK_LEN)
        .min(data.len().saturating_sub(4 + pat_len));
    let rep_start = 4 + pat_len + hay_len;
    let rep_len = (usize::from(data[3]) % MAX_REPLACEMENT_LEN)
        .min(data.len().saturating_sub(rep_start));

    let pat_bytes = &data[4..4 + pat_len];
    let hay_bytes = &data[4 + pat_len..4 + pat_len + hay_len];
    let rep_bytes = &data[rep_start..rep_start + rep_len];

    let pattern = String::from_utf8_lossy(pat_bytes);
    let haystack = String::from_utf8_lossy(hay_bytes);
    let replacement = String::from_utf8_lossy(rep_bytes);

    // 1. Fuzz raw RegExpFlags::parse on arbitrary string slice.
    let _ = RegExpFlags::parse(prefix(&pattern, 8));
    let _ = RegExp::new(&pattern, prefix(&replacement, 6));

    // 2. Compile with structured flags bitmask and exercise all matching/replacement APIs.
    let flags = RegExpFlags {
        ignore_case: (flags_byte & 0x01) != 0,
        multiline: (flags_byte & 0x02) != 0,
        global: (flags_byte & 0x04) != 0,
        dot_all: (flags_byte & 0x08) != 0,
    };

    if let Ok(mut re) = RegExp::with_flags(&pattern, flags) {
        let _ = (re.source(), re.flags(), re.group_count(), re.instruction_count());
        let _ = re.is_match(&haystack);

        if let Some(m) = re.find(&haystack) {
            assert!(m.start <= m.end && m.end <= haystack.len());
            let _ = m.as_str(&haystack);
            for g in 0..=re.group_count().min(16) {
                let _ = m.group(&haystack, g);
            }
        }

        // Test find_at on arbitrary (including non-char-boundary & out-of-bounds) offsets.
        let probe_off = usize::from(read_u16_le(data, 0)) % (haystack.len() + 4);
        let _ = re.find_at(&haystack, probe_off);

        // Stateful exec loop (bounded so zero-width matches with global=true never spin).
        re.last_index = 0;
        for _ in 0..16 {
            let Some(m) = re.exec(&haystack) else {
                break;
            };
            assert!(m.start <= m.end && m.end <= haystack.len());
            let _ = m.as_str(&haystack);
            if flags.global && m.start == m.end {
                if re.last_index < haystack.len() {
                    let step = haystack[re.last_index..]
                        .chars()
                        .next()
                        .map_or(1, char::len_utf8);
                    re.last_index += step;
                } else {
                    break;
                }
            }
        }

        let all = re.find_all(&haystack);
        for m in &all {
            assert!(m.start <= m.end && m.end <= haystack.len());
            let _ = m.as_str(&haystack);
        }

        let _ = re.replace(&haystack, &replacement);
        let _ = re.replace_all(&haystack, &replacement);
    }

    // 3. Adversarial ReDoS-resistance check on classic catastrophic patterns with
    //    fuzz-derived bounded haystacks (must complete in linear O(N * M) time).
    let redos_patterns = [
        "^(a+)+b$",
        "(a|aa)+b",
        "([a-zA-Z]+)*$",
        "(a*)*b",
    ];
    let chosen = redos_patterns[usize::from(flags_byte >> 4) % redos_patterns.len()];
    if let Ok(re) = RegExp::with_flags(chosen, flags) {
        let mut evil = String::with_capacity(hay_len.min(128) + 2);
        for &b in hay_bytes.iter().take(128) {
            evil.push(if (b & 0x07) == 0 { 'b' } else { 'a' });
        }
        let _ = re.is_match(&evil);
        let _ = re.find_all(&evil);
        let _ = re.replace_all(&evil, "[$&:$1]");
    }
}

fn decode_promise_value(data: &[u8], off: usize) -> PromiseValue {
    let tag = data.get(off).copied().unwrap_or(0) % 7;
    match tag {
        0 => PromiseValue::Undefined,
        1 => PromiseValue::Null,
        2 => PromiseValue::Bool((data.get(off + 1).copied().unwrap_or(0) & 1) != 0),
        3 => PromiseValue::Int(read_i64_le(data, off + 1)),
        4 => {
            let bits = u64::from_le_bytes(read_i64_le(data, off + 1).to_le_bytes());
            PromiseValue::Float(f64::from_bits(bits))
        }
        5 => {
            let s_len = usize::from(data.get(off + 1).copied().unwrap_or(0) % 12);
            let end = (off + 2 + s_len).min(data.len());
            let slice = data.get(off + 2..end).unwrap_or(&[]);
            PromiseValue::string(String::from_utf8_lossy(slice).into_owned())
        }
        _ => {
            let e_len = usize::from(data.get(off + 1).copied().unwrap_or(0) % 12);
            let end = (off + 2 + e_len).min(data.len());
            let slice = data.get(off + 2..end).unwrap_or(&[]);
            PromiseValue::error(String::from_utf8_lossy(slice).into_owned())
        }
    }
}

fn fuzz_promise_microtask(data: &[u8]) {
    let mut rt = PromiseRuntime::new();
    let mut pool: Vec<PromiseId> = Vec::with_capacity(32);

    // Seed the pool with a few initial promises.
    pool.push(rt.create_pending());
    pool.push(Promise::resolve(&mut rt, decode_promise_value(data, 0)));
    pool.push(Promise::reject(&mut rt, decode_promise_value(data, 4)));

    let mut cursor = 0usize;
    let mut ops = 0usize;

    while cursor < data.len() && ops < 40 {
        ops += 1;
        let op = data[cursor] % 12;
        cursor += 1;

        match op {
            0 => {
                if pool.len() < 48 {
                    pool.push(rt.create_pending());
                }
            }
            1 => {
                if pool.len() < 48 {
                    let val = decode_promise_value(data, cursor);
                    pool.push(Promise::resolve(&mut rt, val));
                }
                cursor = cursor.saturating_add(4);
            }
            2 => {
                if pool.len() < 48 {
                    let err = decode_promise_value(data, cursor);
                    pool.push(Promise::reject(&mut rt, err));
                }
                cursor = cursor.saturating_add(4);
            }
            3 => {
                let idx = usize::from(data.get(cursor).copied().unwrap_or(0)) % pool.len();
                let val = decode_promise_value(data, cursor + 1);
                let _ = rt.fulfill(pool[idx], val);
                cursor = cursor.saturating_add(5);
            }
            4 => {
                let idx = usize::from(data.get(cursor).copied().unwrap_or(0)) % pool.len();
                let err = decode_promise_value(data, cursor + 1);
                let _ = rt.reject(pool[idx], err);
                cursor = cursor.saturating_add(5);
            }
            5 => {
                // `.then` chaining returning a value, throw, or adopting another promise (including self-cycle test).
                if pool.len() < 48 {
                    let target_idx = usize::from(data.get(cursor).copied().unwrap_or(0)) % pool.len();
                    let mode = data.get(cursor + 1).copied().unwrap_or(0) % 4;
                    let adopt_idx = usize::from(data.get(cursor + 2).copied().unwrap_or(0)) % pool.len();
                    let adopt_pid = pool[adopt_idx];
                    let val = decode_promise_value(data, cursor + 3);
                    let derived = rt.then(
                        pool[target_idx],
                        Some(Box::new(move |_rt, v| match mode {
                            0 => ReactionResult::Value(v),
                            1 => ReactionResult::Throw(val),
                            2 => ReactionResult::Promise(adopt_pid),
                            _ => ReactionResult::Value(val),
                        })),
                        if (mode & 1) == 0 {
                            Some(Box::new(move |_rt, reason| ReactionResult::Value(reason)))
                        } else {
                            None
                        },
                    );
                    pool.push(derived);
                }
                cursor = cursor.saturating_add(6);
            }
            6 => {
                // `.catch` handler.
                if pool.len() < 48 {
                    let idx = usize::from(data.get(cursor).copied().unwrap_or(0)) % pool.len();
                    let fallback = decode_promise_value(data, cursor + 1);
                    let rethrow = (data.get(cursor + 2).copied().unwrap_or(0) & 1) != 0;
                    let derived = rt.catch(
                        pool[idx],
                        Box::new(move |_rt, _reason| {
                            if rethrow {
                                ReactionResult::Throw(fallback)
                            } else {
                                ReactionResult::Value(fallback)
                            }
                        }),
                    );
                    pool.push(derived);
                }
                cursor = cursor.saturating_add(4);
            }
            7 => {
                // `.finally` handler (value, throw, or cleanup promise).
                if pool.len() < 48 {
                    let idx = usize::from(data.get(cursor).copied().unwrap_or(0)) % pool.len();
                    let mode = data.get(cursor + 1).copied().unwrap_or(0) % 3;
                    let cleanup_pid = pool[usize::from(data.get(cursor + 2).copied().unwrap_or(0)) % pool.len()];
                    let derived = rt.finally(
                        pool[idx],
                        Box::new(move |_rt| match mode {
                            0 => ReactionResult::Value(PromiseValue::Undefined),
                            1 => ReactionResult::Throw(PromiseValue::error("finally-err")),
                            _ => ReactionResult::Promise(cleanup_pid),
                        }),
                    );
                    pool.push(derived);
                }
                cursor = cursor.saturating_add(3);
            }
            8 => {
                // `Promise::all` / `Promise::race` / `Promise::all_settled`.
                if pool.len() < 48 {
                    let comb = data.get(cursor).copied().unwrap_or(0) % 3;
                    let count = usize::from(data.get(cursor + 1).copied().unwrap_or(0) % 5);
                    let mut group = Vec::with_capacity(count);
                    for k in 0..count {
                        let pick = usize::from(data.get(cursor + 2 + k).copied().unwrap_or(k as u8))
                            % pool.len();
                        group.push(pool[pick]);
                    }
                    let pid = match comb {
                        0 => Promise::all(&mut rt, &group),
                        1 => Promise::race(&mut rt, &group),
                        _ => Promise::all_settled(&mut rt, &group),
                    };
                    pool.push(pid);
                }
                cursor = cursor.saturating_add(7);
            }
            9 => {
                // Self-cycle and cross-promise `resolve_with` plus invalid PromiseId probe.
                let idx = usize::from(data.get(cursor).copied().unwrap_or(0)) % pool.len();
                let pid = pool[idx];
                rt.resolve_with(pid, ReactionResult::Promise(pid));
                let bogus = PromiseId(99_999);
                let _ = rt.state(bogus);
                let _ = rt.fulfill(bogus, PromiseValue::Null);
                let _ = rt.reject(bogus, PromiseValue::Null);
                cursor = cursor.saturating_add(1);
            }
            10 => {
                // Enqueue a host microtask and step microtasks.
                let counter = Rc::new(RefCell::new(0u32));
                let c_clone = Rc::clone(&counter);
                rt.enqueue_microtask(move |_rt| {
                    *c_clone.borrow_mut() += 1;
                });
                let _ = rt.run_next_microtask();
                let _ = (rt.microtasks().len(), rt.microtasks().is_empty(), rt.microtasks().executed_count());
            }
            _ => {
                // AsyncTaskRunner multi-step async/await state machine.
                if pool.len() < 48 {
                    let p_a = pool[usize::from(data.get(cursor).copied().unwrap_or(0)) % pool.len()];
                    let p_b = pool[usize::from(data.get(cursor + 1).copied().unwrap_or(0)) % pool.len()];
                    let throw_on_err = (data.get(cursor + 2).copied().unwrap_or(0) & 1) != 0;
                    let async_pid = AsyncTaskRunner::spawn(&mut rt, move |_rt, state, input| {
                        match state {
                            0 => AsyncPoll::Await {
                                promise: p_a,
                                next_state: 1,
                            },
                            1 => match input {
                                Ok(_) => AsyncPoll::Await {
                                    promise: p_b,
                                    next_state: 2,
                                },
                                Err(e) => {
                                    if throw_on_err {
                                        AsyncPoll::Throw(e)
                                    } else {
                                        AsyncPoll::Return(PromiseValue::string("recovered"))
                                    }
                                }
                            },
                            _ => match input {
                                Ok(v) => AsyncPoll::Return(v),
                                Err(e) => AsyncPoll::Throw(e),
                            },
                        }
                    });
                    pool.push(async_pid);
                }
                cursor = cursor.saturating_add(3);
            }
        }
    }

    // Drain microtask queue with an explicit safety bound, then inspect rejection tracking.
    let mut drained = 0usize;
    while drained < 256 && rt.run_next_microtask() {
        drained += 1;
    }
    if rt.microtasks().len() < 64 {
        let _ = rt.drain_microtasks();
    }

    let _ = rt.unhandled_rejections();
    let _ = rt.handled_after_rejection();
    let _ = rt.take_unhandled_rejections();

    for &pid in &pool {
        if let Some(st) = rt.state(pid) {
            let _ = (st.is_pending(), st.fulfilled_value(), st.rejected_reason());
            if let PromiseState::Pending = st {
                let _ = st.is_pending();
            }
        }
    }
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

    fuzz_regexp_engine(data);
    fuzz_promise_microtask(data);
});
