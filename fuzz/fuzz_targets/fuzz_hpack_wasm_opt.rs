// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_http::conn_coalesce::{
    san_matches_host, CoalesceProtocol, ConnCoalescer, Origin, ResolvedIp, TlsCertInfo,
};
use sex_http::hpack_dynamic::{
    huffman_decode, huffman_decode_into, huffman_encode, huffman_encoded_len, DynamicTable,
    HpackDecoder, HpackEncoder, IndexingMode,
};
use sex_wasm::linear_mem_guard::{
    classify_access, evaluate_access_in_region, max_elidable_static_offset, GuardPagePolicy,
    MemAccessPlan, RuntimeAccessOutcome, EIGHT_GIB, FOUR_GIB, WASM_PAGE_BYTES,
};
use sex_wasm::peephole_opt::{optimize_peephole, WasmIrOp};

const MAX_INPUT_LEN: usize = 4096;

fn read_u16_le(data: &[u8], off: usize) -> u16 {
    let b0 = data.get(off).copied().unwrap_or(0);
    let b1 = data.get(off + 1).copied().unwrap_or(0);
    u16::from_le_bytes([b0, b1])
}

fn read_i32_le(data: &[u8], off: usize) -> i32 {
    let mut buf = [0u8; 4];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(off + i).copied().unwrap_or(0);
    }
    i32::from_le_bytes(buf)
}

fn read_u32_le(data: &[u8], off: usize) -> u32 {
    let mut buf = [0u8; 4];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(off + i).copied().unwrap_or(0);
    }
    u32::from_le_bytes(buf)
}

fn read_i64_le(data: &[u8], off: usize) -> i64 {
    let mut buf = [0u8; 8];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(off + i).copied().unwrap_or(0);
    }
    i64::from_le_bytes(buf)
}

fn read_u64_le(data: &[u8], off: usize) -> u64 {
    let mut buf = [0u8; 8];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(off + i).copied().unwrap_or(0);
    }
    u64::from_le_bytes(buf)
}

fn fuzz_hpack_dynamic(data: &[u8]) {
    if data.is_empty() {
        return;
    }

    // 1. Raw Huffman decode on arbitrary bytes (must never panic).
    let raw_slice = &data[..data.len().min(512)];
    let _ = huffman_decode(raw_slice);
    let mut bounded_out = Vec::new();
    let max_out = usize::from(data[0]) % 128;
    let _ = huffman_decode_into(raw_slice, &mut bounded_out, max_out);

    // 2. Huffman encode -> decode roundtrip on bounded slice.
    let rt_slice = &data[..data.len().min(256)];
    let encoded = huffman_encode(rt_slice);
    assert_eq!(encoded.len(), huffman_encoded_len(rt_slice));
    let decoded = huffman_decode(&encoded).expect("valid Huffman encoding must decode");
    assert_eq!(decoded.as_slice(), rt_slice);

    // 3. Direct DynamicTable state machine.
    let initial_max = usize::from(read_u16_le(data, 0)) % 1024;
    let mut table = DynamicTable::new(initial_max);
    let mut cursor = 2usize;
    let mut ops = 0usize;
    while cursor < data.len() && ops < 24 {
        ops += 1;
        let op = data[cursor] % 5;
        cursor += 1;
        match op {
            0 => {
                let nlen = usize::from(data.get(cursor).copied().unwrap_or(0)) % 24;
                let vlen = usize::from(data.get(cursor + 1).copied().unwrap_or(0)) % 32;
                let ns = (cursor + 2).min(data.len());
                let ne = (ns + nlen).min(data.len());
                let vs = ne;
                let ve = (vs + vlen).min(data.len());
                let _ = table.insert(data[ns..ne].to_vec(), data[vs..ve].to_vec());
                assert!(table.current_size() <= table.max_size());
                cursor = cursor.saturating_add(2 + nlen.min(8) + vlen.min(8));
            }
            1 => {
                let new_max = usize::from(read_u16_le(data, cursor)) % 1024;
                table.set_max_size(new_max);
                assert!(table.current_size() <= table.max_size());
                cursor = cursor.saturating_add(2);
            }
            2 => {
                let idx = usize::from(data.get(cursor).copied().unwrap_or(0));
                let _ = table.get(idx);
                let _ = table.get_hpack(idx);
                cursor = cursor.saturating_add(1);
            }
            3 => {
                let nlen = usize::from(data.get(cursor).copied().unwrap_or(0)) % 16;
                let vlen = usize::from(data.get(cursor + 1).copied().unwrap_or(0)) % 16;
                let ns = (cursor + 2).min(data.len());
                let ne = (ns + nlen).min(data.len());
                let vs = ne;
                let ve = (vs + vlen).min(data.len());
                let _ = table.lookup(&data[ns..ne], &data[vs..ve]);
                cursor = cursor.saturating_add(4);
            }
            _ => {
                if (data.get(cursor).copied().unwrap_or(0) & 1) != 0 {
                    table.clear();
                    assert!(table.is_empty());
                    assert_eq!(table.current_size(), 0);
                } else {
                    let _ = (table.len(), table.evictions(), table.iter().count());
                }
                cursor = cursor.saturating_add(1);
            }
        }
    }

    // 4. Raw HpackDecoder on arbitrary wire bytes (single block and two-block split).
    let proto_max = 64 + (usize::from(read_u16_le(data, 0)) % 2048);
    let mut raw_dec = HpackDecoder::new(proto_max, 16_384);
    let _ = raw_dec.decode(raw_slice);
    if raw_slice.len() >= 4 {
        let mid = raw_slice.len() / 2;
        raw_dec.set_protocol_max_size(proto_max / 2);
        let _ = raw_dec.decode(&raw_slice[..mid]);
        let _ = raw_dec.decode(&raw_slice[mid..]);
    }

    // 5. Stateful HpackEncoder <-> HpackDecoder roundtrip with dynamic resizes & all indexing modes.
    let use_huffman = (data[0] & 1) != 0;
    let init_sz = 128 + (usize::from(data[0]) * 4);
    let mut enc = HpackEncoder::new(init_sz, use_huffman);
    let mut dec = HpackDecoder::new(init_sz.max(1024), 65_536);

    let mut pos = 1usize;
    for _block in 0..3 {
        if pos >= data.len() {
            break;
        }
        // Optionally resize dynamic table between header blocks.
        if (data[pos] & 0x80) != 0 {
            let next_sz = usize::from(data[pos] & 0x7f) * 8;
            enc.set_max_table_size(next_sz.min(init_sz.max(1024)));
        }
        pos += 1;

        let mut wire = Vec::new();
        let mut expected: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        for _field in 0..6 {
            if pos + 2 >= data.len() {
                break;
            }
            let mode = match data[pos] % 3 {
                0 => IndexingMode::Incremental,
                1 => IndexingMode::WithoutIndexing,
                _ => IndexingMode::NeverIndexed,
            };
            let nlen = 1 + (usize::from(data[pos + 1]) % 16);
            let vlen = usize::from(data[pos + 2]) % 24;
            pos += 3;
            let ne = (pos + nlen).min(data.len());
            let name = &data[pos..ne];
            pos = ne;
            let ve = (pos + vlen).min(data.len());
            let val = &data[pos..ve];
            pos = ve;

            enc.encode_field(name, val, mode, &mut wire);
            expected.push((name.to_vec(), val.to_vec()));
        }

        if !wire.is_empty() {
            let got = dec
                .decode(&wire)
                .expect("encoder output must decode cleanly");
            assert_eq!(got, expected);
        }
    }
    let _ = (enc.dynamic_table().len(), dec.dynamic_table().len());
}

fn build_host(data: &[u8], off: usize) -> String {
    let templates = [
        "cdn.example.com",
        "img.cdn.example.com",
        "api.cdn.example.com",
        "a.b.cdn.example.com",
        "other.example.org",
        "127.0.0.1",
    ];
    let selector = data.get(off).copied().unwrap_or(0);
    if (selector & 1) == 0 {
        String::from(templates[usize::from(selector >> 1) % templates.len()])
    } else {
        let len = usize::from(data.get(off + 1).copied().unwrap_or(4)) % 24;
        let start = (off + 2).min(data.len());
        let end = (start + len).min(data.len());
        String::from_utf8_lossy(&data[start..end]).into_owned()
    }
}

fn build_ip(data: &[u8], off: usize) -> ResolvedIp {
    let b0 = data.get(off).copied().unwrap_or(0);
    if (b0 & 1) == 0 {
        ResolvedIp::v4(192, 0, 2, (b0 >> 1) % 4)
    } else {
        let mut octets = [0u8; 16];
        octets[0] = 0x20;
        octets[1] = 0x01;
        octets[15] = (b0 >> 1) % 4;
        ResolvedIp::v6(octets)
    }
}

fn fuzz_conn_coalesce(data: &[u8]) {
    if data.len() < 4 {
        return;
    }

    // 1. Direct SAN matching on arbitrary UTF-8 strings (including wildcard prefixes & multi-byte UTF-8).
    let split = (usize::from(data[0]) % data.len()).max(1);
    let san_raw = String::from_utf8_lossy(&data[..split.min(64)]);
    let host_raw = String::from_utf8_lossy(&data[split..(split + 64).min(data.len())]);
    let _ = san_matches_host(&san_raw, &host_raw);
    let wildcard_san = format!("*.{san_raw}");
    let _ = san_matches_host(&wildcard_san, &host_raw);

    // 2. Stateful ConnCoalescer fuzz loop.
    let mut coalescer = ConnCoalescer::new();
    let mut next_id = 1u64;
    let mut cursor = 1usize;
    let mut ops = 0usize;

    while cursor < data.len() && ops < 40 {
        ops += 1;
        let op = data[cursor] % 6;
        cursor += 1;

        match op {
            0 | 1 => {
                // Register active H2/H3 connection.
                let proto = if (data.get(cursor).copied().unwrap_or(0) & 1) == 0 {
                    CoalesceProtocol::H2
                } else {
                    CoalesceProtocol::H3
                };
                let scheme = if (data.get(cursor).copied().unwrap_or(0) & 2) == 0 {
                    "https"
                } else {
                    "http"
                };
                let port = if (data.get(cursor).copied().unwrap_or(0) & 4) == 0 {
                    443
                } else {
                    8443
                };
                let host = build_host(data, cursor + 1);
                let origin = Origin::new(scheme, &host, port);
                let ip = build_ip(data, cursor + 2);
                let mut cert = if (data.get(cursor).copied().unwrap_or(0) & 8) != 0 {
                    TlsCertInfo::from_dns_sans(&["*.cdn.example.com", "cdn.example.com"])
                } else {
                    TlsCertInfo::from_dns_sans(&[&host, "*.example.org"])
                };
                cert.has_client_cert = (data.get(cursor).copied().unwrap_or(0) & 16) != 0;
                cert.san_ips.push(ip);
                let _ = (cert.covers_host(&host), cert.covers_ip(ip));
                let partition = u64::from(data.get(cursor).copied().unwrap_or(0) >> 6);

                let id = next_id;
                next_id += 1;
                if partition == 0 {
                    coalescer.register_connection(id, proto, origin, ip, cert);
                } else {
                    coalescer.register_connection_with_partition(
                        id, proto, origin, ip, cert, partition,
                    );
                }
                cursor = cursor.saturating_add(4);
            }
            2 => {
                // Select connection (reuse / coalesce / new).
                let flags = data.get(cursor).copied().unwrap_or(0);
                let proto = if (flags & 1) == 0 {
                    CoalesceProtocol::H2
                } else {
                    CoalesceProtocol::H3
                };
                let scheme = if (flags & 2) == 0 { "https" } else { "http" };
                let port = if (flags & 4) == 0 { 443 } else { 8443 };
                let host = build_host(data, cursor + 1);
                let origin = Origin::new(scheme, &host, port);
                let ips = [build_ip(data, cursor + 2), build_ip(data, cursor + 3)];
                let partition = u64::from(flags >> 6);
                let _ = if partition == 0 {
                    coalescer.select_connection(proto, &origin, &ips)
                } else {
                    coalescer.select_connection_with_partition(proto, &origin, &ips, partition)
                };
                cursor = cursor.saturating_add(4);
            }
            3 => {
                // Record 421 Misdirected Request split.
                let conn_id = 1 + (u64::from(data.get(cursor).copied().unwrap_or(0)) % next_id.max(1));
                let host = build_host(data, cursor + 1);
                let origin = Origin::https(&host, 443);
                let _ = coalescer.record_misdirected_421(conn_id, &origin);
                if let Some(c) = coalescer.get_connection(conn_id) {
                    let _ = (c.blacklisted_origins().len(), c.coalesced_origins().len());
                }
                cursor = cursor.saturating_add(3);
            }
            4 => {
                // Mark draining (GOAWAY).
                let conn_id = 1 + (u64::from(data.get(cursor).copied().unwrap_or(0)) % next_id.max(1));
                let _ = coalescer.mark_draining(conn_id);
                cursor = cursor.saturating_add(1);
            }
            _ => {
                // Remove connection & inspect telemetry.
                let conn_id = 1 + (u64::from(data.get(cursor).copied().unwrap_or(0)) % next_id.max(1));
                let _ = coalescer.remove_connection(conn_id);
                let _ = (coalescer.active_count(), coalescer.telemetry());
                cursor = cursor.saturating_add(1);
            }
        }
    }
}

fn fuzz_wasm_peephole(data: &[u8]) {
    if data.is_empty() {
        return;
    }

    let mut ops = Vec::with_capacity(128);
    let mut cursor = 0usize;

    while cursor < data.len() && ops.len() < 256 {
        let tag = data[cursor] % 26;
        cursor += 1;

        let op = match tag {
            0 => WasmIrOp::Nop,
            1 => {
                // Mix interesting boundary constants (0, 1, -1, i32::MIN, i32::MAX) with arbitrary i32.
                let mode = data.get(cursor).copied().unwrap_or(0);
                let v = match mode % 8 {
                    0 => 0,
                    1 => 1,
                    2 => -1,
                    3 => i32::MIN,
                    4 => i32::MAX,
                    _ => read_i32_le(data, cursor + 1),
                };
                cursor = cursor.saturating_add(5);
                WasmIrOp::I32Const(v)
            }
            2 => {
                let mode = data.get(cursor).copied().unwrap_or(0);
                let v = match mode % 8 {
                    0 => 0,
                    1 => 1,
                    2 => -1,
                    3 => i64::MIN,
                    4 => i64::MAX,
                    _ => read_i64_le(data, cursor + 1),
                };
                cursor = cursor.saturating_add(9);
                WasmIrOp::I64Const(v)
            }
            3 => WasmIrOp::I32Add,
            4 => WasmIrOp::I32Sub,
            5 => WasmIrOp::I32Mul,
            6 => WasmIrOp::I32And,
            7 => WasmIrOp::I32Or,
            8 => WasmIrOp::I32Xor,
            9 => WasmIrOp::I32Shl,
            10 => WasmIrOp::I32ShrS,
            11 => WasmIrOp::I32ShrU,
            12 => WasmIrOp::I64Add,
            13 => WasmIrOp::I64Sub,
            14 => WasmIrOp::I64Mul,
            15 => WasmIrOp::I64And,
            16 => WasmIrOp::I64Or,
            17 => WasmIrOp::I64Xor,
            18 => WasmIrOp::Drop,
            19 => {
                let idx = u32::from(data.get(cursor).copied().unwrap_or(0) % 8);
                cursor = cursor.saturating_add(1);
                WasmIrOp::LocalGet(idx)
            }
            20 => {
                let idx = u32::from(data.get(cursor).copied().unwrap_or(0) % 8);
                cursor = cursor.saturating_add(1);
                WasmIrOp::LocalSet(idx)
            }
            21 => {
                let idx = u32::from(data.get(cursor).copied().unwrap_or(0) % 8);
                cursor = cursor.saturating_add(1);
                WasmIrOp::LocalTee(idx)
            }
            22 => {
                let local = u32::from(data.get(cursor).copied().unwrap_or(0) % 8);
                let imm = read_i32_le(data, cursor + 1);
                cursor = cursor.saturating_add(5);
                WasmIrOp::LocalAddConst { local, imm }
            }
            23 => {
                let local = u32::from(data.get(cursor).copied().unwrap_or(0) % 8);
                let imm = read_i32_le(data, cursor + 1);
                cursor = cursor.saturating_add(5);
                WasmIrOp::LocalSubConst { local, imm }
            }
            24 => {
                let local = u32::from(data.get(cursor).copied().unwrap_or(0) % 8);
                let imm = read_i32_le(data, cursor + 1);
                cursor = cursor.saturating_add(5);
                WasmIrOp::LocalMulConst { local, imm }
            }
            _ => {
                let bid = u32::from(data.get(cursor).copied().unwrap_or(0));
                cursor = cursor.saturating_add(1);
                WasmIrOp::Barrier(bid)
            }
        };
        let _ = op.is_pure_single_push();
        ops.push(op);
    }

    let res = optimize_peephole(&ops);
    assert_eq!(res.stats.input_ops, ops.len());
    assert_eq!(res.stats.output_ops, res.ops.len());
    assert!(res.ops.len() <= ops.len());

    // Second pass must never grow the instruction stream.
    let res2 = optimize_peephole(&res.ops);
    assert!(res2.ops.len() <= res.ops.len());
}

fn fuzz_linear_mem_guard(data: &[u8]) {
    if data.len() < 16 {
        return;
    }

    let mut cursor = 0usize;
    let mut iterations = 0usize;

    while cursor + 16 <= data.len() && iterations < 32 {
        iterations += 1;
        let kind = data[cursor] % 5;
        let flags = data[cursor + 1];
        let raw_a = read_u64_le(data, cursor + 2);
        let raw_b = read_u64_le(data, cursor + 10);
        let base_u32 = read_u32_le(data, cursor + 4);
        let access_width = match flags % 8 {
            0 => 0,
            1 => 1,
            2 => 2,
            3 => 4,
            4 => 8,
            5 => 16,
            6 => u32::MAX,
            _ => read_u32_le(data, cursor + 8),
        };
        let static_offset = match (flags >> 3) % 6 {
            0 => 0,
            1 => raw_a % (FOUR_GIB + 64),
            2 => FOUR_GIB.saturating_sub(u64::from(access_width)),
            3 => u64::from(u32::MAX),
            4 => u64::MAX,
            _ => raw_a,
        };

        let policy = match kind {
            0 => GuardPagePolicy::standard_4gib_plus_4gib(),
            1 => GuardPagePolicy::with_guard_size(
                raw_a % (EIGHT_GIB + 1),
                raw_b % (EIGHT_GIB + 1),
                (raw_a % (FOUR_GIB + 64)).min(FOUR_GIB),
            ),
            2 => GuardPagePolicy::memory64(raw_a),
            3 => GuardPagePolicy::non_guard_paged(raw_a % (FOUR_GIB + 1)),
            _ => GuardPagePolicy {
                reservation_bytes: raw_a,
                guard_bytes: raw_b,
                max_memory_bytes: raw_a.min(FOUR_GIB.saturating_add(WASM_PAGE_BYTES)),
                is_memory64: (flags & 0x20) != 0,
                guard_pages_enabled: (flags & 0x40) != 0,
                zero_extend_index: (flags & 0x80) != 0,
            },
        };

        let plan = classify_access(&policy, static_offset, access_width);
        let _ = (
            plan.is_elided(),
            plan.requires_explicit_check(),
            policy.total_virtual_span(),
            max_elidable_static_offset(&policy, access_width),
        );

        let live_mem = if policy.max_memory_bytes == 0 {
            0
        } else {
            raw_b % (policy.max_memory_bytes.saturating_add(1).max(1))
        };

        let outcome_fuzz =
            evaluate_access_in_region(&policy, live_mem, base_u32, static_offset, access_width);
        let outcome_max =
            evaluate_access_in_region(&policy, live_mem, u32::MAX, static_offset, access_width);

        // Soundness invariant: if classify_access elides the software bounds check,
        // no zero-extended memory32 access (even at base_u32 = u32::MAX) may escape
        // the mapped + PROT_NONE guard region.
        if let MemAccessPlan::ElidedGuardPage { .. } = plan {
            assert_ne!(outcome_fuzz, RuntimeAccessOutcome::EscapesGuardRegion);
            assert_ne!(outcome_max, RuntimeAccessOutcome::EscapesGuardRegion);
        }

        cursor = cursor.saturating_add(16);
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    fuzz_hpack_dynamic(data);
    fuzz_conn_coalesce(data);
    fuzz_wasm_peephole(data);
    fuzz_linear_mem_guard(data);
});
