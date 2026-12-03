// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use core::sync::atomic::AtomicU32;
use libfuzzer_sys::fuzz_target;
use sex_gl::webgpu_compute::{
    execute_render_bundles, BarrierTracker, BindGroup, BindGroupEntry, BindGroupLayout,
    BindGroupLayoutEntry, BindingResource, BindingType, BufferAccess, BufferUsage, ComputePass,
    ComputePipeline, IndexFormat, RenderBundleCommand, RenderBundleDescriptor, RenderBundleEncoder,
    RenderBundleSink, ShaderStage, ShaderStageFlags, TextureFormat,
};
use sex_wasm::simd_threads::{
    f32_fma, f32_sqrt, wasm_f32_max, wasm_f32_min, AtomicWaitTable, WaitBegin, V128,
};
use sex_wasm::{Grants, Guest, Host, Limits};

const MAX_INPUT_LEN: usize = 8192;

const TEXTURE_FORMATS: [TextureFormat; 6] = [
    TextureFormat::Rgba8Unorm,
    TextureFormat::Bgra8Unorm,
    TextureFormat::Rgba16Float,
    TextureFormat::Depth24Plus,
    TextureFormat::Depth24PlusStencil8,
    TextureFormat::Depth32Float,
];

const SHADER_STAGES: [ShaderStage; 3] = [
    ShaderStage::Vertex,
    ShaderStage::Fragment,
    ShaderStage::Compute,
];

struct NullHost;

impl Host for NullHost {
    fn show(&mut self, _text: &[u8]) {}
}

struct CountingSink {
    begins: usize,
    ends: usize,
    commands: usize,
    draws: usize,
}

impl CountingSink {
    fn new() -> Self {
        Self {
            begins: 0,
            ends: 0,
            commands: 0,
            draws: 0,
        }
    }
}

impl RenderBundleSink for CountingSink {
    fn begin_bundle(&mut self) {
        self.begins += 1;
    }

    fn execute(&mut self, command: &RenderBundleCommand) {
        self.commands += 1;
        if command.is_draw() {
            self.draws += 1;
        }
    }

    fn end_bundle(&mut self) {
        self.ends += 1;
    }
}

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

fn read_f32_le(data: &[u8], off: usize) -> f32 {
    f32::from_bits(read_u32_le(data, off))
}

fn read_v128(data: &[u8], off: usize) -> V128 {
    let mut lanes = [0u8; 16];
    for (i, slot) in lanes.iter_mut().enumerate() {
        *slot = data.get(off + i).copied().unwrap_or(0);
    }
    V128(lanes)
}

fn encode_leb128_u32(mut v: u32, out: &mut Vec<u8>) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

/// Wraps arbitrary Wasm body bytes into a minimal valid Wasm module envelope
/// exporting `memory` (1 page) and `_start () -> ()` so wasmi reaches deep
/// instruction/SIMD/atomics validation paths quickly.
fn wrap_in_wasm_module(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(64 + body.len());
    // Magic + version 1
    out.extend_from_slice(&[0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);
    // Type section (id=1): 1 func type () -> ()
    out.extend_from_slice(&[0x01, 0x04, 0x01, 0x60, 0x00, 0x00]);
    // Function section (id=3): 1 func of type 0
    out.extend_from_slice(&[0x03, 0x02, 0x01, 0x00]);
    // Memory section (id=5): 1 memory, min 1 page, max 2 pages
    out.extend_from_slice(&[0x05, 0x04, 0x01, 0x01, 0x01, 0x02]);
    // Export section (id=7): export "memory" (mem 0) and "_start" (func 0)
    out.extend_from_slice(&[
        0x07, 0x13, 0x02, 0x06, b'm', b'e', b'm', b'o', b'r', b'y', 0x02, 0x00, 0x06, b'_', b's',
        b't', b'a', b'r', b't', 0x00, 0x00,
    ]);
    // Code section (id=10): 1 body with 0 locals + `body` + `end` (0x0b)
    let mut func_body = Vec::with_capacity(body.len() + 2);
    func_body.push(0x00); // 0 local decls
    func_body.extend_from_slice(body);
    func_body.push(0x0b); // end

    let mut code_sec = Vec::with_capacity(func_body.len() + 6);
    code_sec.push(0x01); // 1 function body
    encode_leb128_u32(func_body.len() as u32, &mut code_sec);
    code_sec.extend_from_slice(&func_body);

    out.push(0x0a);
    encode_leb128_u32(code_sec.len() as u32, &mut out);
    out.extend_from_slice(&code_sec);
    out
}

fn fuzz_wasm_bytecode_and_simd(data: &[u8]) {
    let guest = Guest {
        name: b"fuzz",
        args: &[],
        grants: Grants::default(),
        limits: Limits {
            memory_bytes: 256 * 1024,
            fuel: Some(50_000),
            io_bytes: 4096,
            console_bytes: 1024,
        },
    };

    // 1. Direct untrusted Wasm binary decode/validate/run (must never panic).
    let _ = sex_wasm::run(data, &guest, NullHost);

    // 2. Wrap a bounded slice as a `_start` function body to exercise instruction
    //    decoding including 0xfd (SIMD128) and 0xfe (atomics) opcodes.
    let body_slice = &data[..data.len().min(256)];
    let wrapped = wrap_in_wasm_module(body_slice);
    let _ = sex_wasm::run(&wrapped, &guest, NullHost);

    // 3. SIMD128 (V128) lane conversions & arithmetic across arbitrary bit patterns (NaN/Inf/subnormals).
    let a = read_v128(data, 0);
    let b = read_v128(data, 16);
    let c = read_v128(data, 32);
    let shift = read_u32_le(data, 48);

    let _ = a.to_i8x16();
    let _ = V128::from_i8x16(a.to_i8x16());
    let _ = V128::from_i16x8(a.to_i16x8());
    let _ = V128::from_u16x8(a.to_u16x8());
    let _ = V128::from_i32x4(a.to_i32x4());
    let _ = V128::from_u32x4(a.to_u32x4());
    let _ = V128::from_f32x4(a.to_f32x4());

    let _ = a.v128_and(b);
    let _ = a.v128_or(b);
    let _ = a.v128_xor(b);
    let _ = a.v128_not();
    let _ = a.bitselect(b, c);

    let f0 = read_f32_le(data, 0);
    let f1 = read_f32_le(data, 4);
    let f2 = read_f32_le(data, 8);
    let _ = f32_sqrt(f0);
    let _ = f32_fma(f0, f1, f2);
    let _ = wasm_f32_min(f0, f1);
    let _ = wasm_f32_max(f0, f1);

    let _ = V128::f32x4_splat(f0);
    let _ = a.f32x4_add(b);
    let _ = a.f32x4_sub(b);
    let _ = a.f32x4_mul(b);
    let _ = a.f32x4_div(b);
    let _ = a.f32x4_min(b);
    let _ = a.f32x4_max(b);
    let _ = a.f32x4_sqrt();
    let _ = a.f32x4_fma(b, c);
    let _ = a.f32x4_dot(b);

    let _ = V128::i32x4_splat(read_u32_le(data, 0) as i32);
    let _ = a.i32x4_add(b);
    let _ = a.i32x4_sub(b);
    let _ = a.i32x4_mul(b);
    let _ = a.i32x4_shl(shift);
    let _ = a.i32x4_shr_s(shift);
    let _ = a.i32x4_shr_u(shift);
    let _ = a.i32x4_bitselect(b, c);

    let _ = a.u8x16_swizzle(b);
    let _ = a.u8x16_add_sat(b);
    let _ = a.u8x16_sub_sat(b);
    let _ = a.u8x16_avgr(b);

    let _ = V128::i16x8_splat(read_u16_le(data, 0) as i16);
    let _ = a.i16x8_extmul_low_s(b);
    let _ = a.i16x8_extmul_high_s(b);
    let _ = a.i16x8_extmul_low_u(b);
    let _ = a.i16x8_extmul_high_u(b);
    let _ = a.i16x8_q15mulr_sat(b);

    // 4. WebAssembly Threads AtomicWaitTable (cooperative wait/poll/cancel/notify + memory bounds).
    let table = AtomicWaitTable::new();
    let mem: [AtomicU32; 16] = core::array::from_fn(|i| AtomicU32::new(read_u32_le(data, i * 4)));
    let mut tokens = Vec::new();
    let mut now_ns = 1_000u64;
    let mut cursor = 0usize;
    let mut ops = 0usize;

    while cursor < data.len() && ops < 48 {
        ops += 1;
        let op = data[cursor] % 6;
        cursor += 1;
        now_ns = now_ns.saturating_add(u64::from(data.get(cursor).copied().unwrap_or(5)));

        match op {
            0 => {
                let addr = u32::from(data.get(cursor).copied().unwrap_or(0) % 16) * 4;
                let current = read_u32_le(data, cursor + 1) as i32;
                let expected = if (data.get(cursor + 5).copied().unwrap_or(0) & 1) == 0 {
                    current
                } else {
                    read_u32_le(data, cursor + 5) as i32
                };
                let timeout_ns = match data.get(cursor + 9).copied().unwrap_or(0) % 4 {
                    0 => -1i64,
                    1 => 0i64,
                    2 => i64::from(read_u16_le(data, cursor + 10)),
                    _ => i64::MAX,
                };
                if let WaitBegin::Waiting(tok) =
                    table.begin_wait32(addr, current, expected, timeout_ns, now_ns)
                {
                    let _ = (tok.addr(), tok.deadline_ns());
                    tokens.push(tok);
                }
                cursor = cursor.saturating_add(12);
            }
            1 => {
                if !tokens.is_empty() {
                    let idx = usize::from(data.get(cursor).copied().unwrap_or(0)) % tokens.len();
                    if table.poll_wait(&tokens[idx], now_ns).is_some() {
                        tokens.swap_remove(idx);
                    }
                }
            }
            2 => {
                if !tokens.is_empty() {
                    let idx = usize::from(data.get(cursor).copied().unwrap_or(0)) % tokens.len();
                    let tok = tokens.swap_remove(idx);
                    table.cancel_wait(&tok);
                }
            }
            3 => {
                let addr = u32::from(data.get(cursor).copied().unwrap_or(0) % 16) * 4;
                let count = u32::from(data.get(cursor + 1).copied().unwrap_or(1) % 8);
                let _ = table.notify(addr, count);
                let _ = table.waiter_count(addr);
                cursor = cursor.saturating_add(2);
            }
            4 => {
                // Deliberately pass arbitrary (including unaligned and out-of-bounds) addresses.
                let addr = u32::from(read_u16_le(data, cursor) % 96);
                let expected = read_u32_le(data, cursor + 2) as i32;
                // Only use timeout=0 here so single-threaded fuzzing never blocks.
                let _ = table.wait32_in_memory(&mem, addr, expected, 0, || now_ns);
                cursor = cursor.saturating_add(6);
            }
            _ => {
                let addr = u32::from(read_u16_le(data, cursor) % 96);
                let count = u32::from(data.get(cursor + 2).copied().unwrap_or(1));
                let _ = table.notify_in_memory(&mem, addr, count);
                cursor = cursor.saturating_add(3);
            }
        }
    }

    for tok in tokens {
        table.cancel_wait(&tok);
    }
    assert_eq!(table.total_waiters(), 0);
}

fn decode_stage_flags(byte: u8) -> ShaderStageFlags {
    let mut flags = ShaderStageFlags::EMPTY;
    if (byte & 1) != 0 {
        flags = flags | ShaderStage::Vertex;
    }
    if (byte & 2) != 0 {
        flags = flags | ShaderStage::Fragment;
    }
    if (byte & 4) != 0 {
        flags = flags | ShaderStage::Compute;
    }
    flags
}

fn decode_buffer_usage(byte: u8) -> BufferUsage {
    let mut u = BufferUsage::EMPTY;
    if (byte & 0x01) != 0 {
        u = u | BufferUsage::COPY_SRC;
    }
    if (byte & 0x02) != 0 {
        u = u | BufferUsage::COPY_DST;
    }
    if (byte & 0x04) != 0 {
        u = u | BufferUsage::INDEX;
    }
    if (byte & 0x08) != 0 {
        u = u | BufferUsage::VERTEX;
    }
    if (byte & 0x10) != 0 {
        u = u | BufferUsage::UNIFORM;
    }
    if (byte & 0x20) != 0 {
        u = u | BufferUsage::STORAGE;
    }
    u
}

fn fuzz_webgpu_compute_and_bundles(data: &[u8]) {
    // 1. Decode BindGroupLayout & BindGroup from fuzz bytes.
    let entry_count = usize::from(data[0]) % 6;
    let mut layout_entries = Vec::with_capacity(entry_count);
    let mut group_entries = Vec::with_capacity(entry_count);

    for i in 0..entry_count {
        let base = 1 + i * 12;
        let binding = u32::from(data.get(base).copied().unwrap_or(i as u8) % 8);
        let vis = decode_stage_flags(data.get(base + 1).copied().unwrap_or(7));
        let ty = match data.get(base + 2).copied().unwrap_or(0) % 4 {
            0 => BindingType::UniformBuffer,
            1 => BindingType::StorageBuffer { read_only: true },
            2 => BindingType::StorageBuffer { read_only: false },
            3 => BindingType::Texture2D,
            _ => BindingType::Sampler,
        };
        let min_size = u64::from(read_u16_le(data, base + 3));
        let has_dyn = (data.get(base + 5).copied().unwrap_or(0) & 1) != 0;
        let le = BindGroupLayoutEntry::new(binding, vis, ty)
            .with_min_binding_size(min_size)
            .with_dynamic_offset(has_dyn);
        layout_entries.push(le);

        let res_id = u32::from(data.get(base + 6).copied().unwrap_or(1) % 8);
        let offset = u64::from(read_u16_le(data, base + 7));
        let size = u64::from(read_u16_le(data, base + 9));
        let usage = decode_buffer_usage(data.get(base + 11).copied().unwrap_or(0x30));
        let resource = match data.get(base + 2).copied().unwrap_or(0) % 5 {
            0..=2 => BindingResource::Buffer {
                buffer_id: res_id,
                offset,
                size,
                usage,
            },
            3 => BindingResource::Texture2D { texture_id: res_id },
            _ => BindingResource::Sampler { sampler_id: res_id },
        };
        group_entries.push(BindGroupEntry { binding, resource });
    }

    let layout_id = u32::from(data.get(1).copied().unwrap_or(1) % 4);
    let layout_res = BindGroupLayout::new(layout_id, layout_entries);
    let mut built_groups: Vec<BindGroup> = Vec::new();

    if let Ok(layout) = layout_res {
        let _ = layout.entries();
        let _ = layout.entry(0);
        let _ = layout.dynamic_offset_count();
        assert!(layout.structurally_compatible(&layout));
        for stage in SHADER_STAGES {
            let _ = layout.is_visible_to(0, stage);
        }

        let group_id = u32::from(data.get(2).copied().unwrap_or(1) % 4);
        if let Ok(bg) = BindGroup::new(group_id, layout.clone(), group_entries) {
            for stage in SHADER_STAGES {
                let _ = bg.validate_stage_access(0, 0, stage);
            }
            built_groups.push(bg);
        }

        // 2. ComputePipeline & ComputePass fuzzing.
        let mut pass = ComputePass::new();
        let wx = u32::from(data.get(3).copied().unwrap_or(1) % 32);
        let wy = u32::from(data.get(4).copied().unwrap_or(1) % 32);
        let wz = u32::from(data.get(5).copied().unwrap_or(1) % 8);
        let pipe_id = u32::from(data.get(6).copied().unwrap_or(1) % 4);
        if let Ok(pipeline) = ComputePipeline::new(pipe_id, [wx, wy, wz], vec![layout]) {
            let _ = pipeline.bind_group_layouts();
            pass.set_pipeline(pipeline);
        }
        if let Some(bg) = built_groups.first().cloned() {
            let slot = u32::from(data.get(7).copied().unwrap_or(0) % 6);
            let _ = pass.set_bind_group(slot, bg);
        }
        let dx = read_u32_le(data, 8) % 70_000;
        let dy = read_u32_le(data, 12) % 70_000;
        let dz = read_u32_le(data, 16) % 70_000;
        let _ = pass.dispatch_workgroups(dx, dy, dz);
        let _ = pass.dispatch_workgroups(dx % 64, 1, 1);
        let _ = pass.barrier_tracker().barriers();
        let _ = pass.dispatches();
        let _ = pass.finish();
    }

    // 3. Direct BarrierTracker hazard fuzzing (RAW/WAR/WAW/aliasing).
    let mut tracker = BarrierTracker::new();
    let mut cursor = 0usize;
    let mut dispatches = 0usize;
    while cursor + 4 <= data.len() && dispatches < 16 {
        dispatches += 1;
        let n_bufs = usize::from(data[cursor] % 4);
        cursor += 1;
        let mut accesses = Vec::with_capacity(n_bufs);
        for _ in 0..n_bufs {
            if cursor + 2 > data.len() {
                break;
            }
            let buf_id = u32::from(data[cursor] % 6).max(1);
            let acc = if (data[cursor + 1] & 1) == 0 {
                BufferAccess::Read
            } else {
                BufferAccess::Write
            };
            accesses.push((buf_id, acc));
            cursor += 2;
        }
        let _ = tracker.record_dispatch(dispatches, &accesses);
        let _ = tracker.last_access(1);
    }
    let _ = tracker.barriers();
    tracker.reset();

    // 4. RenderBundleDescriptor, RenderBundleEncoder command stream, and replay fuzzing.
    let color_fmt = TEXTURE_FORMATS[usize::from(data[0]) % 3];
    let depth_fmt = match data.get(1).copied().unwrap_or(0) % 4 {
        0 => None,
        1 => Some(TextureFormat::Depth24Plus),
        2 => Some(TextureFormat::Depth24PlusStencil8),
        _ => Some(TextureFormat::Depth32Float),
    };
    let mut desc = RenderBundleDescriptor::single_color(color_fmt, depth_fmt);
    desc.sample_count = match data.get(2).copied().unwrap_or(1) % 4 {
        0 => 0,
        1 => 1,
        2 => 4,
        _ => 8,
    };
    let _ = desc.validate();

    let valid_desc = RenderBundleDescriptor::single_color(color_fmt, depth_fmt);
    let mut encoder = RenderBundleEncoder::new(valid_desc.clone())
        .expect("single_color descriptor must validate");

    let mut cursor = 3usize;
    let mut ops = 0usize;
    while cursor < data.len() && ops < 64 {
        ops += 1;
        let op = data[cursor] % 9;
        cursor += 1;
        match op {
            0 => {
                let pid = u32::from(data.get(cursor).copied().unwrap_or(1) % 8);
                let _ = encoder.set_pipeline(pid);
                cursor = cursor.saturating_add(1);
            }
            1 => {
                let group_idx = u32::from(data.get(cursor).copied().unwrap_or(0) % 6);
                let bg_id = u32::from(data.get(cursor + 1).copied().unwrap_or(1) % 8);
                let n_off = usize::from(data.get(cursor + 2).copied().unwrap_or(0) % 3);
                let mut dyn_offs = Vec::with_capacity(n_off);
                for k in 0..n_off {
                    let raw = u32::from(read_u16_le(data, cursor + 3 + k * 2));
                    dyn_offs.push(raw);
                }
                let _ = encoder.set_bind_group(group_idx, bg_id, &dyn_offs);
                cursor = cursor.saturating_add(3 + n_off * 2);
            }
            2 => {
                if let Some(bg) = built_groups.first() {
                    let group_idx = u32::from(data.get(cursor).copied().unwrap_or(0) % 6);
                    let n_off = usize::from(data.get(cursor + 1).copied().unwrap_or(0) % 3);
                    let dyn_offs: Vec<u32> = (0..n_off).map(|k| (k as u32) * 256).collect();
                    let _ = encoder.set_bind_group_checked(group_idx, bg, &dyn_offs);
                }
                cursor = cursor.saturating_add(2);
            }
            3 => {
                let slot = u32::from(data.get(cursor).copied().unwrap_or(0) % 10);
                let buf_id = u32::from(data.get(cursor + 1).copied().unwrap_or(1) % 8);
                let off = u64::from(read_u16_le(data, cursor + 2));
                let sz = if (data.get(cursor + 4).copied().unwrap_or(0) & 1) == 0 {
                    None
                } else {
                    Some(read_u64_le(data, cursor + 5))
                };
                let _ = encoder.set_vertex_buffer(slot, buf_id, off, sz);
                cursor = cursor.saturating_add(13);
            }
            4 => {
                let buf_id = u32::from(data.get(cursor).copied().unwrap_or(1) % 8);
                let fmt = if (data.get(cursor + 1).copied().unwrap_or(0) & 1) == 0 {
                    IndexFormat::Uint16
                } else {
                    IndexFormat::Uint32
                };
                let off = u64::from(read_u16_le(data, cursor + 2));
                let _ = encoder.set_index_buffer(buf_id, fmt, off, None);
                cursor = cursor.saturating_add(4);
            }
            5 => {
                let vc = read_u32_le(data, cursor);
                let fv = read_u32_le(data, cursor + 4);
                let _ = encoder.draw(vc, fv);
                cursor = cursor.saturating_add(8);
            }
            6 => {
                let ic = read_u32_le(data, cursor);
                let fi = read_u32_le(data, cursor + 4);
                let bv = read_u32_le(data, cursor + 8) as i32;
                let _ = encoder.draw_indexed(ic, fi, bv);
                cursor = cursor.saturating_add(12);
            }
            7 => {
                let vc = read_u32_le(data, cursor);
                let inst = read_u32_le(data, cursor + 4);
                let fv = read_u32_le(data, cursor + 8);
                let fi = read_u32_le(data, cursor + 12);
                let _ = encoder.draw_instanced(vc, inst, fv, fi);
                cursor = cursor.saturating_add(16);
            }
            _ => {
                let ic = read_u32_le(data, cursor);
                let inst = read_u32_le(data, cursor + 4);
                let fi = read_u32_le(data, cursor + 8);
                let bv = read_u32_le(data, cursor + 12) as i32;
                let finst = read_u32_le(data, cursor + 16);
                let _ = encoder.draw_indexed_instanced(ic, inst, fi, bv, finst);
                cursor = cursor.saturating_add(20);
            }
        }
    }

    let bundle = encoder.finish();
    assert_eq!(bundle.is_empty(), bundle.command_count() == 0);
    assert_eq!(bundle.commands().len(), bundle.command_count());

    let mut sink = CountingSink::new();
    let executed = bundle
        .replay(&valid_desc, &mut sink)
        .expect("matching descriptor must replay");
    assert_eq!(executed, bundle.command_count());
    assert_eq!(sink.commands, bundle.command_count());
    assert_eq!(sink.draws, bundle.draw_count());
    assert_eq!(sink.begins, 1);
    assert_eq!(sink.ends, 1);

    // Replay multiple bundles via execute_render_bundles and verify mismatch rejection.
    let mut multi_sink = CountingSink::new();
    let total = execute_render_bundles(&valid_desc, &[&bundle, &bundle], &mut multi_sink)
        .expect("two compatible bundles must execute");
    assert_eq!(total, bundle.command_count() * 2);
    assert_eq!(multi_sink.begins, 2);
    assert_eq!(multi_sink.ends, 2);

    let mismatched_desc = RenderBundleDescriptor::single_color(
        if color_fmt == TextureFormat::Rgba8Unorm {
            TextureFormat::Bgra8Unorm
        } else {
            TextureFormat::Rgba8Unorm
        },
        depth_fmt,
    );
    let mut fail_sink = CountingSink::new();
    assert!(execute_render_bundles(&mismatched_desc, &[&bundle], &mut fail_sink).is_err());
    assert_eq!(fail_sink.commands, 0);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    fuzz_wasm_bytecode_and_simd(data);
    fuzz_webgpu_compute_and_bundles(data);
});
