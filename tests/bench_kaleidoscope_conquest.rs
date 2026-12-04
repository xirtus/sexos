// SPDX-License-Identifier: GPL-3.0-only
//! Standalone host-runnable Release Benchmark Suite for Kaleidoscope Web Engine
//! (Waves 30–33 zero-dependency production modules).
//!
//! Benchmarks:
//! 1. `bench_es2024_parse_component_bundle`          — ES2024 lexer + parser (MB/s & µs/parse)
//! 2. `bench_json_parse_and_stringify_api_payload`   — RFC 8259 JSON parse + stringify (MB/s)
//! 3. `bench_webcrypto_aes256_gcm_encrypt_decrypt`   — NIST SP 800-38D AES-256-GCM (MB/s)
//! 4. `bench_flexbox_200_item_responsive_layout`     — W3C Flexbox 200-item wrap (µs/frame vs 240 Hz)
//! 5. `bench_css4_math_calc_and_selector_specificity`— CSS4 `calc`/`clamp` + Selectors L4 (evals/s)
//! 6. `bench_http_gzip_inflate_cdn_asset`            — RFC 1952/1951 GZIP inflate + CRC-32 (MB/s)
//! 7. `bench_wgsl_pbr_shader_parse_and_validate`     — WGSL PBR shader parser & validator (µs/shader)
//! 8. `bench_threejs_1000_node_frustum_cull_and_sort`— 1,000-node SceneGraph cull & sort (µs/frame vs 240 Hz)
//!
//! Run with:
//!   rustc -O --edition=2021 --test -D warnings tests/bench_kaleidoscope_conquest.rs -o /tmp/bench_kaleidoscope_conquest && /tmp/bench_kaleidoscope_conquest --nocapture

#[allow(dead_code)]
#[path = "../crates/sex-js/src/es2024_parser.rs"]
pub mod es2024_parser;

#[allow(dead_code)]
#[path = "../crates/sex-js/src/es_stdlib.rs"]
pub mod es_stdlib;

#[allow(dead_code)]
#[path = "../crates/sex-js/src/webcrypto_subtle.rs"]
pub mod webcrypto_subtle;

#[allow(dead_code)]
#[path = "../crates/sex-html/src/flexbox_layout.rs"]
pub mod flexbox_layout;

#[allow(dead_code)]
#[path = "../crates/sex-html/src/css4_selectors_funcs.rs"]
pub mod css4_selectors_funcs;

#[allow(dead_code)]
#[path = "../crates/sex-http/src/http_cache_compress.rs"]
pub mod http_cache_compress;

#[allow(dead_code)]
#[path = "../crates/sex-gl/src/wgsl_webgpu_render.rs"]
pub mod wgsl_webgpu_render;

#[allow(dead_code)]
#[path = "../crates/sex-gl/src/threejs_scene_graph.rs"]
pub mod threejs_scene_graph;

use std::hint::black_box;
use std::time::Instant;

use css4_selectors_funcs::{eval_css_math, LengthContext, Selector4, Specificity};
use es2024_parser::Es2024Parser;
use es_stdlib::{json_parse, json_stringify};
use flexbox_layout::{
    compute_flexbox_layout, AlignContent, AlignItems, AlignSelf, Edges, FlexBasis,
    FlexContainerStyle, FlexDirection, FlexItem, FlexWrap, JustifyContent,
};
use http_cache_compress::{decode_gzip, wrap_gzip_from_deflate, DecoderLimits};
use threejs_scene_graph::{Aabb, Camera, DepthRange, Quat, SceneGraph, Transform3D, Vec3};
use webcrypto_subtle::{aes_gcm_decrypt, aes_gcm_encrypt};
use wgsl_webgpu_render::{parse_wgsl, ShaderStage};

const FRAME_BUDGET_240HZ_US: f64 = 4_166.666_666_7;

// ============================================================================
// 1. ES2024 Component Bundle Parse Throughput
// ============================================================================

fn build_es2024_component_bundle(copies: usize) -> String {
    let mut src = String::with_capacity(copies * 640);
    src.push_str("import { useState, useEffect, useMemo } from 'react';\n");
    src.push_str("import { telemetry } from './telemetry.js';\n\n");
    for i in 0..copies {
        src.push_str(&format!(
            r#"export class PanelController{i} {{
    #cache = new Map();
    static version = 2026_12_03;
    constructor(config = {{}}) {{
        const {{ theme = 'dark', limit = 100, ...rest }} = config;
        this.theme = theme;
        this.limit = limit;
        this.meta = rest?.meta ?? {{ retries: 3 }};
    }}
    async fetchItems(endpoint, {{ signal, page = 1 }} = {{}}) {{
        const key = `${{endpoint}}:${{page}}:${{this.theme}}`;
        if (this.#cache.has(key)) return this.#cache.get(key);
        try {{
            const payload = await telemetry.load(endpoint, {{ signal, page }});
            const rows = (payload?.items ?? []).map((item, idx) => ({{
                id: item?.id ?? idx,
                label: item?.title || `Item #${{idx}}`,
                score: (item?.weight ?? 1) * 1.25 + (idx % 7),
            }}));
            this.#cache.set(key, rows);
            return rows;
        }} catch {{
            return [];
        }}
    }}
}}
"#,
            i = i
        ));
    }
    src
}

#[test]
fn bench_es2024_parse_component_bundle() {
    let bundle = build_es2024_component_bundle(24);
    let bytes = bundle.len();
    assert!(bytes > 12_000, "expected realistic >12 KB JS bundle, got {} B", bytes);

    // Warmup
    for _ in 0..8 {
        let prog = Es2024Parser::parse_module(black_box(&bundle)).expect("valid ES2024 module");
        black_box(prog);
    }

    const ITERS: usize = 120;
    let t0 = Instant::now();
    let mut total_stmts = 0usize;
    for _ in 0..ITERS {
        let prog = Es2024Parser::parse_module(black_box(&bundle)).expect("valid ES2024 module");
        total_stmts += prog.body.len();
        black_box(prog);
    }
    let elapsed = t0.elapsed();
    let secs = elapsed.as_secs_f64();
    let us_per_parse = (secs * 1e6) / (ITERS as f64);
    let mb_per_sec = ((bytes * ITERS) as f64 / (1024.0 * 1024.0)) / secs;

    assert_eq!(total_stmts, ITERS * 26); // 2 imports + 24 exported classes
    println!(
        "BENCH bench_es2024_parse_component_bundle bytes={} iters={} us_per_parse={:.2} throughput_mb_s={:.2}",
        bytes, ITERS, us_per_parse, mb_per_sec
    );

    assert!(
        mb_per_sec > 1.0,
        "ES2024 parser throughput {:.2} MB/s fell below 1.0 MB/s budget",
        mb_per_sec
    );
}

// ============================================================================
// 2. JSON Parse & Stringify API Payload Throughput
// ============================================================================

fn build_api_json_payload(records: usize) -> String {
    let mut s = String::with_capacity(records * 260);
    s.push_str(r#"{"status":"ok","version":34,"cursor":"eyJwYWdlIjoxfQ==","items":["#);
    for i in 0..records {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!(
            r#"{{"id":{id},"slug":"item-{id}","active":{active},"score":{score}.75,"tags":["kaleidoscope","wave34","lane8"],"metrics":{{"fps":240,"latency_us":{lat},"dropped":0}},"note":null}}"#,
            id = i + 1,
            active = if i % 3 == 0 { "false" } else { "true" },
            score = (i * 17) % 1000,
            lat = 120 + (i * 13) % 900,
        ));
    }
    s.push_str("]}");
    s
}

#[test]
fn bench_json_parse_and_stringify_api_payload() {
    let payload = build_api_json_payload(150);
    let bytes = payload.len();
    assert!(bytes > 20_000, "expected >20 KB JSON payload, got {} B", bytes);

    // Warmup + correctness check
    let parsed0 = json_parse(black_box(&payload)).expect("valid JSON");
    let serialized0 = json_stringify(black_box(&parsed0), None)
        .expect("stringify ok")
        .expect("non-empty JSON");
    assert!(serialized0.len() > 18_000);
    for _ in 0..8 {
        let v = json_parse(black_box(&payload)).unwrap();
        let out = json_stringify(black_box(&v), None).unwrap().unwrap();
        black_box(out);
    }

    const ITERS: usize = 150;
    let t0 = Instant::now();
    let mut total_out_bytes = 0usize;
    for _ in 0..ITERS {
        let v = json_parse(black_box(&payload)).unwrap();
        let out = json_stringify(black_box(&v), None).unwrap().unwrap();
        total_out_bytes += out.len();
        black_box(out);
    }
    let elapsed = t0.elapsed();
    let secs = elapsed.as_secs_f64();
    // Both parse (input bytes) + stringify (output bytes) processed per iteration.
    let total_bytes = (bytes * ITERS) + total_out_bytes;
    let mb_per_sec = (total_bytes as f64 / (1024.0 * 1024.0)) / secs;
    let us_per_rt = (secs * 1e6) / (ITERS as f64);

    println!(
        "BENCH bench_json_parse_and_stringify_api_payload payload_bytes={} iters={} us_per_roundtrip={:.2} throughput_mb_s={:.2}",
        bytes, ITERS, us_per_rt, mb_per_sec
    );

    assert!(
        mb_per_sec > 2.0,
        "JSON parse+stringify throughput {:.2} MB/s fell below 2.0 MB/s budget",
        mb_per_sec
    );
}

// ============================================================================
// 3. WebCrypto AES-256-GCM Encrypt + Decrypt Throughput
// ============================================================================

#[test]
fn bench_webcrypto_aes256_gcm_encrypt_decrypt() {
    const PAYLOAD_LEN: usize = 64 * 1024; // 64 KiB TLS/WebCrypto record chunk
    const ITERS: usize = 40;

    let key = [0x5Au8; 32]; // AES-256
    let iv = [0xA5u8; 12]; // 96-bit GCM nonce
    let aad = b"kaleidoscope:webcrypto:tls13:record:v1";
    let mut plaintext = vec![0u8; PAYLOAD_LEN];
    for (i, b) in plaintext.iter_mut().enumerate() {
        *b = ((i.wrapping_mul(31).wrapping_add(17)) & 0xFF) as u8;
    }

    // Warmup + round-trip verification
    let ct0 = aes_gcm_encrypt(&key, &iv, aad, &plaintext, 128).expect("AES-256-GCM encrypt");
    let pt0 = aes_gcm_decrypt(&key, &iv, aad, &ct0, 128).expect("AES-256-GCM decrypt");
    assert_eq!(pt0, plaintext);

    let t0 = Instant::now();
    let mut acc = 0usize;
    for iter in 0..ITERS {
        let mut iter_iv = iv;
        iter_iv[11] = iter as u8;
        let ct = aes_gcm_encrypt(
            black_box(&key),
            black_box(&iter_iv),
            black_box(aad),
            black_box(&plaintext),
            128,
        )
        .unwrap();
        let pt = aes_gcm_decrypt(
            black_box(&key),
            black_box(&iter_iv),
            black_box(aad),
            black_box(&ct),
            128,
        )
        .unwrap();
        acc = acc.wrapping_add(pt.len());
        black_box(pt);
    }
    let elapsed = t0.elapsed();
    let secs = elapsed.as_secs_f64();
    // 2x PAYLOAD_LEN per iteration (64 KiB encrypt + 64 KiB decrypt = 128 KiB/iter).
    let total_bytes = 2 * PAYLOAD_LEN * ITERS;
    let mb_per_sec = (total_bytes as f64 / (1024.0 * 1024.0)) / secs;
    let us_per_pair = (secs * 1e6) / (ITERS as f64);

    assert_eq!(acc, PAYLOAD_LEN * ITERS);
    println!(
        "BENCH bench_webcrypto_aes256_gcm_encrypt_decrypt chunk_bytes={} iters={} us_per_enc_dec={:.2} throughput_mb_s={:.2}",
        PAYLOAD_LEN, ITERS, us_per_pair, mb_per_sec
    );

    assert!(
        mb_per_sec > 0.5,
        "WebCrypto AES-256-GCM throughput {:.2} MB/s fell below 0.5 MB/s budget",
        mb_per_sec
    );
}

// ============================================================================
// 4. Flexbox 200-Item Responsive Layout (vs 4,166 µs 240 Hz Budget)
// ============================================================================

#[test]
fn bench_flexbox_200_item_responsive_layout() {
    const ITEM_COUNT: usize = 200;
    const ITERS: usize = 2_000;

    let container = FlexContainerStyle {
        direction: FlexDirection::Row,
        wrap: FlexWrap::Wrap,
        justify_content: JustifyContent::SpaceBetween,
        align_items: AlignItems::Stretch,
        align_content: AlignContent::FlexStart,
        row_gap: 12.0,
        column_gap: 16.0,
        padding: Edges::all(16.0),
        width: Some(1280.0),
        height: None,
    };

    let mut items = Vec::with_capacity(ITEM_COUNT);
    for i in 0..ITEM_COUNT {
        let mut item = FlexItem::new(i as u64 + 1);
        item.order = ((i % 5) as i32) - 2;
        item.flex_grow = if i % 3 == 0 { 2.0 } else { 1.0 };
        item.flex_shrink = 1.0;
        item.flex_basis = match i % 4 {
            0 => FlexBasis::Px(140.0 + (i % 7) as f32 * 10.0),
            1 => FlexBasis::Percent(22.0),
            2 => FlexBasis::Auto,
            _ => FlexBasis::Px(180.0),
        };
        item.min_main = Some(110.0);
        item.max_main = Some(360.0);
        item.intrinsic_min_content = 90.0;
        item.intrinsic_max_content = 160.0 + (i % 5) as f32 * 15.0;
        item.intrinsic_cross = 64.0 + (i % 4) as f32 * 18.0;
        item.margin = Edges::symmetric(4.0, 6.0);
        item.align_self = match i % 5 {
            0 => AlignSelf::Center,
            1 => AlignSelf::FlexStart,
            _ => AlignSelf::Auto,
        };
        items.push(item);
    }

    // Warmup
    for _ in 0..64 {
        let res = compute_flexbox_layout(black_box(&container), black_box(&items));
        black_box(res);
    }

    let t0 = Instant::now();
    let mut last_lines = 0usize;
    let mut last_items = 0usize;
    for _ in 0..ITERS {
        let res = compute_flexbox_layout(black_box(&container), black_box(&items));
        last_lines = res.lines.len();
        last_items = res.items.len();
        black_box(res);
    }
    let elapsed = t0.elapsed();
    let us_per_frame = (elapsed.as_secs_f64() * 1e6) / (ITERS as f64);
    let pct_budget = (us_per_frame / FRAME_BUDGET_240HZ_US) * 100.0;

    assert_eq!(last_items, ITEM_COUNT);
    assert!(last_lines > 10, "expected multi-line wrap for 200 items, got {} lines", last_lines);
    println!(
        "BENCH bench_flexbox_200_item_responsive_layout items={} lines={} iters={} us_per_frame={:.2} budget_240hz_us=4166.67 pct_budget={:.2}%",
        ITEM_COUNT, last_lines, ITERS, us_per_frame, pct_budget
    );

    assert!(
        us_per_frame < FRAME_BUDGET_240HZ_US,
        "Flexbox 200-item layout {:.2} µs/frame exceeded 4,166.67 µs 240 Hz budget",
        us_per_frame
    );
}

// ============================================================================
// 5. CSS4 Math `calc()`/`clamp()` & Selector L4 Specificity Throughput
// ============================================================================

#[test]
fn bench_css4_math_calc_and_selector_specificity() {
    let ctx = LengthContext {
        font_size_px: 16.0,
        root_font_size_px: 16.0,
        viewport_width_px: 1920.0,
        viewport_height_px: 1080.0,
        dynamic_viewport_height_px: 1080.0,
        percentage_base_px: 1280.0,
    };

    let math_exprs = [
        "clamp(1rem, calc(2vw + 0.5rem), 3rem)",
        "min(calc(100% - 32px), 1200px)",
        "max(16px, calc(1.5rem + 4px))",
        "calc((100vw - 2 * 24px) / 4 + 0.5em)",
        "clamp(240px, calc(33.333% - 16px), 480px)",
        "calc(50vh - min(10rem, 120px))",
    ];

    let selectors = [
        ":is(.card, .panel) > h2:not(.hidden)",
        "nav ul > li:nth-child(2n+1 of .active)",
        "article:has(> figure img) .caption",
        "#app :where(.grid, .flex) [data-theme=\"dark\"]",
        "main > section.hero + section :is(a, button):hover",
        "form input[type=\"email\"]:not(:disabled):focus",
    ];

    // Warmup + semantic checks
    for expr in &math_exprs {
        let v = eval_css_math(expr, &ctx).expect("valid CSS math");
        assert!(v.is_finite() && v > 0.0);
    }
    let s0 = Selector4::parse(selectors[3]).expect("valid selector");
    assert_eq!(s0.specificity(), Specificity::new(1, 1, 0)); // #app + [data-theme], :where() = 0

    const ROUNDS: usize = 3_000;
    let ops_per_round = math_exprs.len() + selectors.len();
    let total_evals = ROUNDS * ops_per_round;

    let t0 = Instant::now();
    let mut checksum = 0.0f64;
    let mut spec_acc = 0u64;
    for _ in 0..ROUNDS {
        for expr in &math_exprs {
            let v = eval_css_math(black_box(expr), black_box(&ctx)).unwrap();
            checksum += v;
        }
        for sel in &selectors {
            let parsed = Selector4::parse(black_box(sel)).unwrap();
            let sp = parsed.specificity();
            spec_acc = spec_acc.wrapping_add((sp.0 as u64) * 100 + (sp.1 as u64) * 10 + sp.2 as u64);
        }
    }
    let elapsed = t0.elapsed();
    black_box(checksum);
    black_box(spec_acc);

    let secs = elapsed.as_secs_f64();
    let evals_per_sec = (total_evals as f64) / secs;

    println!(
        "BENCH bench_css4_math_calc_and_selector_specificity evals={} elapsed_ms={:.2} evals_per_sec={:.0}",
        total_evals,
        secs * 1e3,
        evals_per_sec
    );

    assert!(
        evals_per_sec > 25_000.0,
        "CSS4 math+selector throughput {:.0} evals/s fell below 25,000 evals/s budget",
        evals_per_sec
    );
}

// ============================================================================
// 6. HTTP GZIP Inflate of 64 KiB CDN Asset (Fixed Huffman + LZ77 + CRC-32)
// ============================================================================

struct LsbBitWriter {
    out: Vec<u8>,
    acc: u32,
    bits: u32,
}

impl LsbBitWriter {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            acc: 0,
            bits: 0,
        }
    }

    fn write_lsb(&mut self, val: u32, n: u32) {
        self.acc |= (val & ((1u32 << n) - 1)) << self.bits;
        self.bits += n;
        while self.bits >= 8 {
            self.out.push((self.acc & 0xFF) as u8);
            self.acc >>= 8;
            self.bits -= 8;
        }
    }

    fn write_msb(&mut self, val: u32, n: u32) {
        for i in (0..n).rev() {
            self.write_lsb((val >> i) & 1, 1);
        }
    }

    fn write_fixed_literal(&mut self, byte: u8) {
        if byte <= 143 {
            self.write_msb(0x30 + byte as u32, 8);
        } else {
            self.write_msb(0x190 + (byte as u32 - 144), 9);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.out.push((self.acc & 0xFF) as u8);
        }
        self.out
    }
}

/// Build a realistic 64 KiB CDN JS/CSS asset compressed with RFC 1951 Fixed Huffman
/// literals + LZ77 back-references (`len=64, dist=64`) and wrapped in RFC 1952 GZIP.
fn build_gzipped_cdn_asset() -> (Vec<u8>, Vec<u8>) {
    // 64-byte realistic minified JS/CSS chunk repeated via LZ77 + varied literal headers.
    const CHUNK: &[u8; 64] =
        b"export const token=(a,b)=>a?.value??b.fallback||\"kaleidoscope\";\n";
    const BLOCKS: usize = 256; // 256 * (64 literal + 3*64 LZ77) = 65,536 bytes

    let mut original = Vec::with_capacity(65_536);
    let mut bw = LsbBitWriter::new();
    bw.write_lsb(1, 1); // BFINAL = 1
    bw.write_lsb(1, 2); // BTYPE = 01 (Fixed Huffman)

    for b in 0..BLOCKS {
        // Emit 64 literal bytes (with slight per-block variation in byte 0..2).
        for (i, &ch) in CHUNK.iter().enumerate() {
            let byte = if i == 62 {
                b'0' + (b % 10) as u8
            } else {
                ch
            };
            original.push(byte);
            bw.write_fixed_literal(byte);
        }
        // Emit 3 LZ77 back-references of length 64, distance 64.
        // RFC 1951 length 64: sym 276 (base 59, 3 extra bits, extra = 5).
        // Fixed Huffman code for sym 276 (256..279 -> 7-bit code 0..23): 276 - 256 = 20.
        // RFC 1951 distance 64: dist code 11 (base 49, 4 extra bits, extra = 15).
        for _ in 0..3 {
            let start = original.len() - 64;
            for k in 0..64 {
                let byte = original[start + k];
                original.push(byte);
            }
            bw.write_msb(276 - 256, 7);
            bw.write_lsb(5, 3);
            bw.write_msb(11, 5);
            bw.write_lsb(15, 4);
        }
    }
    bw.write_msb(0, 7); // End-of-block (256)
    let deflate = bw.finish();
    let gz = wrap_gzip_from_deflate(&deflate, &original);
    (original, gz)
}

#[test]
fn bench_http_gzip_inflate_cdn_asset() {
    let (original, gz) = build_gzipped_cdn_asset();
    let limits = DecoderLimits::default();
    assert_eq!(original.len(), 65_536);

    // Warmup + exact round-trip verification
    let decoded0 = decode_gzip(black_box(&gz), &limits).expect("valid gzip stream");
    assert_eq!(decoded0, original);
    for _ in 0..8 {
        let d = decode_gzip(black_box(&gz), &limits).unwrap();
        black_box(d);
    }

    const ITERS: usize = 200;
    let t0 = Instant::now();
    let mut total_out = 0usize;
    for _ in 0..ITERS {
        let d = decode_gzip(black_box(&gz), &limits).unwrap();
        total_out += d.len();
        black_box(d);
    }
    let elapsed = t0.elapsed();
    let secs = elapsed.as_secs_f64();
    let mb_per_sec = (total_out as f64 / (1024.0 * 1024.0)) / secs;
    let us_per_inflate = (secs * 1e6) / (ITERS as f64);

    assert_eq!(total_out, original.len() * ITERS);
    println!(
        "BENCH bench_http_gzip_inflate_cdn_asset gz_bytes={} raw_bytes={} ratio={:.2}x iters={} us_per_inflate={:.2} throughput_mb_s={:.2}",
        gz.len(),
        original.len(),
        original.len() as f64 / gz.len() as f64,
        ITERS,
        us_per_inflate,
        mb_per_sec
    );

    assert!(
        mb_per_sec > 5.0,
        "HTTP GZIP inflate throughput {:.2} MB/s fell below 5.0 MB/s budget",
        mb_per_sec
    );
}

// ============================================================================
// 7. WGSL PBR Shader Parse & Validate (µs/shader)
// ============================================================================

const PBR_WGSL_SHADER: &str = r#"
    struct CameraUniform {
        view_proj: mat4x4<f32>,
        inv_view_proj: mat4x4<f32>,
        camera_pos: vec3<f32>,
        exposure: f32,
    };

    struct MaterialUniform {
        base_color_factor: vec4<f32>,
        emissive_factor: vec3<f32>,
        metallic_factor: f32,
        roughness_factor: f32,
        normal_scale: f32,
        occlusion_strength: f32,
        alpha_cutoff: f32,
    };

    struct LightData {
        direction: vec3<f32>,
        intensity: f32,
        color: vec3<f32>,
        range: f32,
    };

    struct VertexInput {
        @location(0) position: vec3<f32>,
        @location(1) normal: vec3<f32>,
        @location(2) tangent: vec4<f32>,
        @location(3) uv: vec2<f32>,
    };

    struct VertexOutput {
        @builtin(position) clip_pos: vec4<f32>,
        @location(0) world_pos: vec3<f32>,
        @location(1) world_normal: vec3<f32>,
        @location(2) uv: vec2<f32>,
    };

    @group(0) @binding(0) var<uniform> camera: CameraUniform;
    @group(0) @binding(1) var<storage, read> lights: array<LightData>;
    @group(1) @binding(0) var<uniform> material: MaterialUniform;
    @group(1) @binding(1) var albedo_tex: texture_2d<f32>;
    @group(1) @binding(2) var normal_tex: texture_2d<f32>;
    @group(1) @binding(3) var mr_tex: texture_2d<f32>;
    @group(1) @binding(4) var linear_sampler: sampler;
    @group(2) @binding(0) var env_cubemap: texture_cube<f32>;
    @group(2) @binding(1) var shadow_map: texture_depth_2d;
    @group(2) @binding(2) var shadow_sampler: sampler_comparison;

    @vertex fn vs_pbr_main(in: VertexInput) -> VertexOutput {
        var out: VertexOutput;
        out.clip_pos = camera.view_proj * vec4<f32>(in.position, 1.0);
        out.world_pos = in.position;
        out.world_normal = in.normal;
        out.uv = in.uv;
        return out;
    }

    @fragment fn fs_pbr_main(in: VertexOutput) -> @location(0) vec4<f32> {
        /* Metallic-roughness GGX PBR fragment shader /* nested comment */ */
        let base = material.base_color_factor;
        let lit = base.rgb * camera.exposure + material.emissive_factor;
        return vec4<f32>(lit, base.a);
    }
"#;

#[test]
fn bench_wgsl_pbr_shader_parse_and_validate() {
    // Warmup + validation checks
    let m0 = parse_wgsl(black_box(PBR_WGSL_SHADER)).expect("valid PBR WGSL");
    assert_eq!(m0.structs.len(), 5);
    assert_eq!(m0.bindings.len(), 10);
    assert_eq!(m0.entry_points.len(), 2);
    assert!(m0.find_entry_point("vs_pbr_main", ShaderStage::Vertex).is_some());
    assert!(m0.find_entry_point("fs_pbr_main", ShaderStage::Fragment).is_some());

    for _ in 0..32 {
        let m = parse_wgsl(black_box(PBR_WGSL_SHADER)).unwrap();
        black_box(m);
    }

    const ITERS: usize = 2_000;
    let t0 = Instant::now();
    let mut binding_acc = 0usize;
    for _ in 0..ITERS {
        let m = parse_wgsl(black_box(PBR_WGSL_SHADER)).unwrap();
        binding_acc += m.bindings.len();
        black_box(m);
    }
    let elapsed = t0.elapsed();
    let us_per_shader = (elapsed.as_secs_f64() * 1e6) / (ITERS as f64);

    assert_eq!(binding_acc, ITERS * 10);
    println!(
        "BENCH bench_wgsl_pbr_shader_parse_and_validate shader_bytes={} structs={} bindings={} iters={} us_per_shader={:.2}",
        PBR_WGSL_SHADER.len(),
        m0.structs.len(),
        m0.bindings.len(),
        ITERS,
        us_per_shader
    );

    assert!(
        us_per_shader < 2_000.0,
        "WGSL PBR shader parse+validate {:.2} µs/shader exceeded 2,000 µs budget",
        us_per_shader
    );
}

// ============================================================================
// 8. Three.js 1,000-Node SceneGraph Frustum Cull & Sort (vs 240 Hz Budget)
// ============================================================================

#[test]
fn bench_threejs_1000_node_frustum_cull_and_sort() {
    const GROUPS: usize = 10;
    const CHILDREN_PER_GROUP: usize = 100; // 1,000 renderable leaf nodes
    const ITERS: usize = 500;

    let mut scene = SceneGraph::new();
    let mut group_ids = Vec::with_capacity(GROUPS);
    let unit_bounds = Aabb::new(Vec3::new(-0.8, -0.8, -0.8), Vec3::new(0.8, 0.8, 0.8));

    for g in 0..GROUPS {
        let gx = ((g as f32) - 4.5) * 18.0;
        let root_t = Transform3D {
            position: Vec3::new(gx, 0.0, -35.0),
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        };
        let gid = scene.add_node(format!("group_{}", g), root_t);
        group_ids.push(gid);

        for c in 0..CHILDREN_PER_GROUP {
            let row = (c / 10) as f32;
            let col = (c % 10) as f32;
            let local = Transform3D {
                position: Vec3::new((col - 4.5) * 2.2, (row - 4.5) * 2.2, ((c % 7) as f32 - 3.0) * 6.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            };
            let cid = scene
                .add_child(gid, format!("mesh_{}_{}", g, c), local)
                .expect("parent exists");
            let transparent = (c % 7) == 0;
            scene
                .attach_renderable(
                    cid,
                    (c % 16) as u32,
                    (g % 8) as u32,
                    transparent,
                    if transparent { 1 } else { 0 },
                    Some(unit_bounds),
                )
                .expect("attach ok");
        }
    }

    let camera = Camera::perspective(
        Vec3::new(0.0, 2.0, 25.0),
        Vec3::new(0.0, 0.0, -35.0),
        Vec3::new(0.0, 1.0, 0.0),
        core::f32::consts::FRAC_PI_3,
        16.0 / 9.0,
        0.1,
        200.0,
    )
    .with_depth_range(DepthRange::WebGpu);

    // Warmup + correctness check
    let q0 = scene.build_draw_queue(&camera);
    assert_eq!(q0.opaque.len() + q0.transparent.len() + q0.culled_count, GROUPS * CHILDREN_PER_GROUP);
    assert!(q0.opaque.len() > 0, "expected visible opaque nodes in frustum");
    assert!(q0.culled_count > 0, "expected frustum-culled nodes outside FOV");

    for _ in 0..16 {
        let q = scene.build_draw_queue(black_box(&camera));
        black_box(q);
    }

    let t0 = Instant::now();
    let mut last_opaque = 0usize;
    let mut last_transparent = 0usize;
    let mut last_culled = 0usize;
    for i in 0..ITERS {
        // Animate one group root per frame so world-matrix propagation runs realistically.
        let gid = group_ids[i % GROUPS];
        let angle = (i as f32) * 0.01;
        let _ = scene.set_rotation(gid, Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), angle));
        let q = scene.build_draw_queue(black_box(&camera));
        last_opaque = q.opaque.len();
        last_transparent = q.transparent.len();
        last_culled = q.culled_count;
        black_box(q);
    }
    let elapsed = t0.elapsed();
    let us_per_frame = (elapsed.as_secs_f64() * 1e6) / (ITERS as f64);
    let pct_budget = (us_per_frame / FRAME_BUDGET_240HZ_US) * 100.0;

    assert_eq!(last_opaque + last_transparent + last_culled, 1_000);
    println!(
        "BENCH bench_threejs_1000_node_frustum_cull_and_sort nodes=1000 visible_opaque={} visible_transparent={} culled={} iters={} us_per_frame={:.2} budget_240hz_us=4166.67 pct_budget={:.2}%",
        last_opaque, last_transparent, last_culled, ITERS, us_per_frame, pct_budget
    );

    assert!(
        us_per_frame < FRAME_BUDGET_240HZ_US,
        "Three.js 1,000-node frustum cull & sort {:.2} µs/frame exceeded 4,166.67 µs 240 Hz budget",
        us_per_frame
    );
}
