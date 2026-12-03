// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../apps/vegavis/src/gguf_loader.rs"]
mod gguf_loader;

#[allow(dead_code)]
#[path = "../../apps/vegavis/src/quant_matmul.rs"]
mod quant_matmul;

#[allow(dead_code)]
#[path = "../../crates/gemini-client/src/kv_cache_flash.rs"]
mod kv_cache_flash;

#[allow(dead_code)]
#[path = "../../crates/gemini-client/src/local_transformer.rs"]
mod local_transformer;

#[allow(dead_code)]
#[path = "../../apps/files/src/vector_index.rs"]
mod vector_index;

#[allow(dead_code)]
#[path = "../../apps/files/src/spotlight_recall.rs"]
mod spotlight_recall;

use gguf_loader::{BpeTokenizer, GgmlType, GgufBuilder, GgufFile, GgufValue, SpecialTokens};
use kv_cache_flash::{
    gqa_flash_attention, gqa_flash_attention_paged, KvQuantMode, PagedKvCache,
};
use local_transformer::{
    apply_rope, rms_norm, silu, swiglu_ffn, LocalTransformer, TokenSampler, TransformerConfig,
};
use quant_matmul::{
    dequantize_block_q4_0, dequantize_block_q8_0, dequantize_q4_0, dequantize_q8_0,
    dot_q4_0_f32, dot_q4_0_q8_0, dot_q8_0_f32, dot_q8_0_q8_0, f16_to_f32, f32_to_f16,
    matvec_f32_ref, matvec_q4_0, matvec_q8_0, quantization_snr, quantize_block_q4_0,
    quantize_block_q8_0, quantize_q4_0, quantize_q8_0, BlockQ4_0, BlockQ8_0, QK4_0, QK8_0,
};
use spotlight_recall::{
    exp_f32, ln_f32, PrivacyPolicy, RankWeights, RecallItem, RecallSource, SpotlightRecall,
};
use vector_index::{
    cosine_similarity_f32, hash_ngrams_embed, l2_normalize_in_place, sqrt_f32, HnswConfig,
    QuantizedVec, SemanticIndex,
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

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_u64(&mut self) -> u64 {
        let lo = self.next_u32() as u64;
        let hi = self.next_u32() as u64;
        lo | (hi << 32)
    }

    fn next_f32_raw(&mut self) -> f32 {
        f32::from_bits(self.next_u32())
    }

    fn next_f32_bounded(&mut self, scale: f32) -> f32 {
        let raw = self.next_u16() as i16 as f32;
        (raw / 32768.0) * scale
    }

    fn next_ascii_string(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len.max(1) + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = self.next_u8();
            let ch = match b % 42 {
                0..=25 => (b'a' + (b % 26)) as char,
                26..=35 => (b'0' + (b % 10)) as char,
                36 => ' ',
                37 => '/',
                38 => '_',
                39 => '.',
                40 => '-',
                _ => ':',
            };
            s.push(ch);
        }
        s
    }

    fn remaining(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }
}

fn fuzz_gguf_and_bpe(data: &[u8]) {
    // 1. Direct untrusted binary parse of GGUF v2/v3 container.
    if let Ok(file) = GgufFile::parse(data) {
        for tensor in file.tensors.iter().take(16) {
            let _ = tensor.element_count();
            let _ = file.tensor_data(data, &tensor.name);
            let _ = file.tensor_slice(data, tensor);
        }
        let _ = file.get_metadata("general.architecture");
        let _ = file.get_metadata("general.alignment");
        if let Ok(tok) = BpeTokenizer::from_gguf(&file) {
            let sample = String::from_utf8_lossy(&data[..data.len().min(64)]);
            let ids = tok.encode_with_special(&sample, true, true);
            let _ = tok.decode(&ids);
            let _ = tok.decode_skip_special(&ids);
            let _ = tok.decode_bytes(&ids, false);
        }
    }

    // 2. Round-trip GgufBuilder -> GgufFile::parse with fuzzed metadata & tensors.
    let mut cur = ByteCursor::new(data);
    let version = if cur.next_bool() { 3 } else { 2 };
    let alignment = if cur.next_bool() { 64 } else { 32 };
    let mut builder = GgufBuilder::new(version)
        .with_alignment(alignment)
        .add_metadata(
            "general.architecture",
            GgufValue::String(cur.next_ascii_string(16)),
        )
        .add_metadata("llama.context_length", GgufValue::Uint32(cur.next_u32()))
        .add_metadata("llama.rope.freq_base", GgufValue::Float32(cur.next_f32_raw()))
        .add_metadata("custom.flag", GgufValue::Bool(cur.next_bool()));

    let q4_payload = vec![cur.next_u8(); 18];
    let q8_payload = vec![cur.next_u8(); 34];
    let f32_payload = vec![cur.next_u8(); 16];
    builder = builder
        .add_tensor("blk.0.attn_q.weight", vec![32], GgmlType::Q4_0, q4_payload)
        .add_tensor("blk.0.attn_k.weight", vec![32], GgmlType::Q8_0, q8_payload)
        .add_tensor("output_norm.weight", vec![4], GgmlType::F32, f32_payload);

    let built = builder.build();
    if let Ok(parsed) = GgufFile::parse(&built) {
        let _ = parsed.tensor_data(&built, "blk.0.attn_q.weight");
        let _ = parsed.tensor_data(&built, "blk.0.attn_k.weight");
        let _ = parsed.tensor_data(&built, "output_norm.weight");
    }

    // 3. Direct BpeTokenizer construction + encode/decode on arbitrary UTF-8 bytes.
    let mut vocab = vec![
        "<s>".to_string(),
        "</s>".to_string(),
        "<|eot_id|>".to_string(),
        "a".to_string(),
        "b".to_string(),
        "c".to_string(),
        "ab".to_string(),
        "abc".to_string(),
        "<0x00>".to_string(),
        "<0x20>".to_string(),
        "<0x21>".to_string(),
        "<0xff>".to_string(),
    ];
    let extra_vocab = (cur.next_u8() as usize) % 6;
    for _ in 0..extra_vocab {
        let tok_s = cur.next_ascii_string(8);
        if !tok_s.is_empty() {
            vocab.push(tok_s);
        }
    }
    let merges = vec![
        ("a".to_string(), "b".to_string()),
        ("ab".to_string(), "c".to_string()),
    ];
    let special = SpecialTokens {
        bos: Some(0),
        eos: Some(1),
        eot: Some(2),
    };
    let tok = BpeTokenizer::new(vocab, merges, special);
    let _ = tok.vocab_size();
    let _ = tok.special_tokens();
    let rem = cur.remaining();
    let text = String::from_utf8_lossy(&rem[..rem.len().min(96)]);
    let add_bos = cur.next_bool();
    let add_eos = cur.next_bool();
    let encoded = tok.encode(&text);
    let _ = tok.decode(&encoded);
    let encoded_sp = tok.encode_with_special(&text, add_bos, add_eos);
    let _ = tok.decode_skip_special(&encoded_sp);
    let _ = tok.decode_bytes(&encoded_sp, true);
}

fn fuzz_quant_matmul(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. f16 <-> f32 edge cases (subnormals, NaN, Inf, normal).
    for _ in 0..8 {
        let bits = cur.next_u16();
        let f = f16_to_f32(bits);
        let _ = f32_to_f16(f);
        let raw_f = cur.next_f32_raw();
        let _ = f16_to_f32(f32_to_f16(raw_f));
    }

    // 2. Raw byte decoding of Q4_0 and Q8_0 blocks.
    let _ = BlockQ4_0::from_bytes(data);
    if let Ok(blocks) = BlockQ4_0::vec_from_bytes(&data[..data.len().min(18 * 8)]) {
        for blk in blocks.iter().take(4) {
            let bytes = blk.to_bytes();
            let _ = BlockQ4_0::from_bytes(&bytes);
            let _ = dequantize_block_q4_0(blk);
        }
        let _ = dequantize_q4_0(&blocks);
    }
    let _ = BlockQ8_0::from_bytes(data);
    if let Ok(blocks) = BlockQ8_0::vec_from_bytes(&data[..data.len().min(34 * 8)]) {
        for blk in blocks.iter().take(4) {
            let bytes = blk.to_bytes();
            let _ = BlockQ8_0::from_bytes(&bytes);
            let _ = dequantize_block_q8_0(blk);
        }
        let _ = dequantize_q8_0(&blocks);
    }

    // 3. Quantize, dot products, matvec, and SNR on bounded dimensions.
    let n_blocks = ((cur.next_u8() as usize) % 3) + 1;
    let cols = n_blocks * QK4_0;
    let rows = ((cur.next_u8() as usize) % 4) + 1;

    let mut w_f32 = Vec::with_capacity(rows * cols);
    for _ in 0..(rows * cols) {
        w_f32.push(cur.next_f32_bounded(4.0));
    }
    let mut x_f32 = Vec::with_capacity(cols);
    for _ in 0..cols {
        x_f32.push(cur.next_f32_bounded(4.0));
    }

    let mut single_blk = [0.0f32; QK8_0];
    single_blk.copy_from_slice(&x_f32[..QK8_0]);
    let b4 = quantize_block_q4_0(&single_blk);
    let _ = dequantize_block_q4_0(&b4);
    let b8 = quantize_block_q8_0(&single_blk);
    let _ = dequantize_block_q8_0(&b8);

    if let (Ok(w_q4), Ok(w_q8), Ok(x_q8)) = (
        quantize_q4_0(&w_f32),
        quantize_q8_0(&w_f32),
        quantize_q8_0(&x_f32),
    ) {
        let _ = dot_q4_0_f32(&w_q4[..n_blocks], &x_f32);
        let _ = dot_q4_0_q8_0(&w_q4[..n_blocks], &x_q8);
        let _ = dot_q8_0_f32(&w_q8[..n_blocks], &x_f32);
        let _ = dot_q8_0_q8_0(&w_q8[..n_blocks], &x_q8);

        let mut y_q4 = vec![0.0f32; rows];
        let mut y_q8 = vec![0.0f32; rows];
        let mut y_ref = vec![0.0f32; rows];
        let _ = matvec_q4_0(&w_q4, &x_f32, cols, rows, &mut y_q4);
        let _ = matvec_q8_0(&w_q8, &x_f32, cols, rows, &mut y_q8);
        let _ = matvec_f32_ref(&w_f32, &x_f32, cols, rows, &mut y_ref);
        let _ = quantization_snr(&y_ref, &y_q4);
        let _ = quantization_snr(&y_ref, &y_q8);

        // Error paths: unaligned / mismatched slices must return Err without panicking.
        let _ = quantize_q4_0(&x_f32[..1]);
        let _ = quantize_q8_0(&x_f32[..1]);
        let _ = dot_q4_0_f32(&w_q4[..n_blocks], &x_f32[..1]);
        let _ = quantization_snr(&y_ref, &y_q4[..rows - 1]);
    }
}

fn fuzz_kv_cache_and_flash(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    let n_layers = ((cur.next_u8() as usize) % 2) + 1;
    let n_kv_heads = ((cur.next_u8() as usize) % 2) + 1;
    let n_heads = n_kv_heads * (((cur.next_u8() as usize) % 2) + 1);
    let head_dim = match cur.next_u8() % 3 {
        0 => 2,
        1 => 4,
        _ => 8,
    };
    let block_size = ((cur.next_u8() as usize) % 3) + 2;
    let quant_mode = if cur.next_bool() {
        KvQuantMode::Int8
    } else {
        KvQuantMode::F32
    };
    let window_size = if cur.next_bool() {
        Some((((cur.next_u8() as usize) % 3) + 1) * block_size)
    } else {
        None
    };
    let max_mem = 64 * 1024;

    if let Ok(mut cache) = PagedKvCache::new(
        n_layers,
        n_kv_heads,
        head_dim,
        block_size,
        quant_mode,
        max_mem,
        window_size,
    ) {
        let mut seqs: Vec<usize> = vec![0];
        let kv_stride = n_kv_heads * head_dim;
        let q_stride = n_heads * head_dim;
        let ops = ((cur.next_u8() as usize) % 24) + 1;

        for _ in 0..ops {
            let op = cur.next_u8() % 6;
            let seq_id = seqs[(cur.next_u8() as usize) % seqs.len()];
            let layer = (cur.next_u8() as usize) % n_layers;

            match op {
                0 | 1 => {
                    let k: Vec<f32> = (0..kv_stride).map(|_| cur.next_f32_bounded(3.0)).collect();
                    let v: Vec<f32> = (0..kv_stride).map(|_| cur.next_f32_bounded(3.0)).collect();
                    let _ = cache.append_for_seq(seq_id, layer, &k, &v);
                }
                2 => {
                    if seqs.len() < 4 {
                        if let Ok(new_seq) = cache.fork_sequence(seq_id) {
                            seqs.push(new_seq);
                        }
                    }
                }
                3 => {
                    if seq_id != 0 {
                        let _ = cache.release_sequence(seq_id);
                        seqs.retain(|&s| s != seq_id);
                    }
                }
                4 => {
                    let q: Vec<f32> = (0..q_stride).map(|_| cur.next_f32_bounded(3.0)).collect();
                    let mut out = vec![0.0f32; q_stride];
                    gqa_flash_attention_paged(&q, &cache, seq_id, layer, n_heads, &mut out);
                }
                _ => {
                    let pos = (cur.next_u8() as usize) % 8;
                    let kv_head = (cur.next_u8() as usize) % n_kv_heads;
                    let mut k_out = vec![0.0f32; head_dim];
                    let mut v_out = vec![0.0f32; head_dim];
                    let _ = cache.read_kv(seq_id, layer, pos, kv_head, &mut k_out, &mut v_out);
                }
            }
        }

        let _ = cache.memory_bytes();
        let _ = cache.live_block_count();
        let _ = cache.shared_block_count();
        let _ = cache.seq_len_for(0, 0);
        let _ = cache.evicted_tokens_for(0, 0);
        cache.clear();
    }

    // Standalone dense tiled gqa_flash_attention.
    let q_len = ((cur.next_u8() as usize) % 3) + 1;
    let kv_len = ((cur.next_u8() as usize) % 6) + 1;
    let tile_size = ((cur.next_u8() as usize) % 4) + 1;
    let causal = cur.next_bool();
    let q: Vec<f32> = (0..(q_len * n_heads * head_dim))
        .map(|_| cur.next_f32_bounded(4.0))
        .collect();
    let k: Vec<f32> = (0..(kv_len * n_kv_heads * head_dim))
        .map(|_| cur.next_f32_bounded(4.0))
        .collect();
    let v: Vec<f32> = (0..(kv_len * n_kv_heads * head_dim))
        .map(|_| cur.next_f32_bounded(4.0))
        .collect();
    let mut out = vec![0.0f32; q_len * n_heads * head_dim];
    gqa_flash_attention(
        &q, &k, &v, q_len, kv_len, n_heads, n_kv_heads, head_dim, tile_size, causal, &mut out,
    );
}

fn fuzz_local_transformer_and_sampler(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. Standalone kernel primitives: rms_norm, apply_rope, silu, swiglu_ffn.
    let _ = silu(cur.next_f32_raw());
    let n_kv_heads = ((cur.next_u8() as usize) % 2) + 1;
    let n_heads = n_kv_heads * (((cur.next_u8() as usize) % 2) + 1);
    let head_dim = if cur.next_bool() { 4 } else { 2 };
    let hidden = n_heads * head_dim;
    let inter = hidden * 2;

    let x: Vec<f32> = (0..hidden).map(|_| cur.next_f32_bounded(5.0)).collect();
    let w: Vec<f32> = (0..hidden).map(|_| cur.next_f32_bounded(2.0)).collect();
    let mut norm_out = vec![0.0f32; hidden];
    rms_norm(&x, &w, 1e-5, &mut norm_out);
    apply_rope(&mut norm_out, n_heads, head_dim, (cur.next_u8() as usize) % 16, 10_000.0);

    let w_gate: Vec<f32> = (0..(inter * hidden))
        .map(|_| cur.next_f32_bounded(1.0))
        .collect();
    let w_up: Vec<f32> = (0..(inter * hidden))
        .map(|_| cur.next_f32_bounded(1.0))
        .collect();
    let w_down: Vec<f32> = (0..(hidden * inter))
        .map(|_| cur.next_f32_bounded(1.0))
        .collect();
    let mut ffn_out = vec![0.0f32; hidden];
    swiglu_ffn(&x, &w_gate, &w_up, &w_down, hidden, inter, &mut ffn_out);

    // 2. End-to-end LocalTransformer + TokenSampler generation.
    let vocab_size = ((cur.next_u8() as usize) % 12) + 4;
    let cfg = TransformerConfig {
        vocab_size,
        hidden_size: hidden,
        intermediate_size: inter,
        n_layers: ((cur.next_u8() as usize) % 2) + 1,
        n_heads,
        n_kv_heads,
        head_dim,
        rms_norm_eps: 1e-5,
        rope_theta: 10_000.0,
        max_seq_len: 10,
        kv_block_size: 2,
        kv_quant_mode: if cur.next_bool() {
            KvQuantMode::Int8
        } else {
            KvQuantMode::F32
        },
        kv_window_size: if cur.next_bool() { Some(6) } else { None },
        kv_max_memory_bytes: 32 * 1024,
    };

    if let Ok(model) = LocalTransformer::new_deterministic(cfg, cur.next_u64()) {
        let prompt_len = ((cur.next_u8() as usize) % 3) + 1;
        let prompt: Vec<usize> = (0..prompt_len)
            .map(|_| (cur.next_u8() as usize) % vocab_size)
            .collect();
        let max_new = ((cur.next_u8() as usize) % 4) + 1;
        let seed = cur.next_u64();

        let mut sampler = match cur.next_u8() % 4 {
            0 => TokenSampler::greedy(),
            1 => TokenSampler::temperature(cur.next_f32_bounded(2.0).abs() + 0.05, seed),
            2 => TokenSampler::top_k(((cur.next_u8() as usize) % vocab_size) + 1, 0.8, seed),
            _ => TokenSampler::top_p(
                (cur.next_f32_bounded(1.0).abs()).clamp(0.05, 1.0),
                0.9,
                seed,
            ),
        };
        if cur.next_bool() {
            sampler = sampler.with_repetition_penalty(1.25, ((cur.next_u8() as usize) % 8) + 1);
        }

        let _ = model.generate(&prompt, max_new, &mut sampler);

        // Direct TokenSampler stress with arbitrary logits (including NaN/Inf).
        let logit_len = ((cur.next_u8() as usize) % 16) + 1;
        let logits: Vec<f32> = (0..logit_len).map(|_| cur.next_f32_raw()).collect();
        let hist: Vec<usize> = (0..4).map(|_| (cur.next_u8() as usize) % 32).collect();
        let sampled = sampler.sample(&logits, &hist);
        assert!(sampled < logit_len);
    }
}

fn fuzz_vector_index_and_spotlight_recall(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. Transcendental & vector primitives.
    for _ in 0..6 {
        let x = cur.next_f32_raw();
        let _ = sqrt_f32(x);
        let _ = ln_f32(x);
        let _ = exp_f32(x);
    }

    let dim = match cur.next_u8() % 3 {
        0 => 8,
        1 => 16,
        _ => 32,
    };
    let mut va: Vec<f32> = (0..dim).map(|_| cur.next_f32_bounded(10.0)).collect();
    let vb: Vec<f32> = (0..dim).map(|_| cur.next_f32_bounded(10.0)).collect();
    let _ = l2_normalize_in_place(&mut va);
    let _ = cosine_similarity_f32(&va, &vb);
    let qa = QuantizedVec::from_f32(&va);
    let qb = QuantizedVec::from_f32(&vb);
    let _ = qa.dequantize();
    let _ = qa.dot_i32(&qb);
    let _ = qa.cosine_similarity(&qb);
    let _ = hash_ngrams_embed(&cur.next_ascii_string(32), dim);

    // 2. SemanticIndex HNSW graph lifecycle.
    let hnsw_cfg = HnswConfig {
        dim,
        m: ((cur.next_u8() as usize) % 6) + 2,
        ef_construction: ((cur.next_u8() as usize) % 12) + 4,
        ef_search: ((cur.next_u8() as usize) % 12) + 4,
    };
    let mut idx = SemanticIndex::with_config(hnsw_cfg);
    let ops = ((cur.next_u8() as usize) % 16) + 1;
    for i in 0..ops {
        match cur.next_u8() % 5 {
            0 => {
                let emb: Vec<f32> = (0..dim).map(|_| cur.next_f32_bounded(5.0)).collect();
                let _ = idx.upsert(i as u64, cur.next_ascii_string(16), &emb);
            }
            1 => {
                let _ = idx.upsert_text(
                    (cur.next_u8() as u64) % 16,
                    cur.next_ascii_string(16),
                    &cur.next_ascii_string(40),
                );
            }
            2 => {
                let _ = idx.delete((cur.next_u8() as u64) % 16);
            }
            3 => {
                let _ = idx.search_text(&cur.next_ascii_string(24), 5);
            }
            _ => {
                idx.compact();
            }
        }
    }
    let _ = idx.stats();

    // 3. SpotlightRecall hybrid semantic + BM25 + recency + Collar privacy policy.
    let mut policy = PrivacyPolicy::new();
    policy.add_locked_vault("/vault/secret");
    policy.add_excluded_prefix("/private/tmp");
    let weights = RankWeights::default();
    let mut recall = SpotlightRecall::with_config(HnswConfig::new(16), weights, policy);

    let sources = [
        RecallSource::File,
        RecallSource::PdfPage,
        RecallSource::CodeSymbol,
        RecallSource::Clipboard,
        RecallSource::SplicyTranscript,
    ];
    let recall_ops = ((cur.next_u8() as usize) % 14) + 1;
    for i in 0..recall_ops {
        match cur.next_u8() % 5 {
            0 | 1 => {
                let src = sources[(cur.next_u8() as usize) % sources.len()];
                let uri = match cur.next_u8() % 4 {
                    0 => format!("/vault/secret/{}", cur.next_ascii_string(12)),
                    1 => format!("private://tab/{}", cur.next_ascii_string(12)),
                    2 => format!("/home/docs/{}", cur.next_ascii_string(16)),
                    _ => cur.next_ascii_string(24),
                };
                let item = RecallItem {
                    doc_id: (i as u64) + 1,
                    source: src,
                    uri,
                    title: cur.next_ascii_string(24),
                    body: cur.next_ascii_string(64),
                    timestamp_secs: cur.next_u64() % 2_000_000_000,
                    is_private_tab: cur.next_bool(),
                    embedding: None,
                };
                let _ = recall.ingest(item);
            }
            2 => {
                let _ = recall.lock_vault("/home/docs");
            }
            3 => {
                let _ = recall.unlock_vault("/home/docs");
            }
            _ => {
                let query = cur.next_ascii_string(24);
                let now = cur.next_u64() % 2_000_000_000;
                let _ = recall.search(&query, now, 5, None);
            }
        }
    }
    let _ = recall.stats();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    match data[0] % 5 {
        0 => fuzz_gguf_and_bpe(&data[1..]),
        1 => fuzz_quant_matmul(&data[1..]),
        2 => fuzz_kv_cache_and_flash(&data[1..]),
        3 => fuzz_local_transformer_and_sampler(&data[1..]),
        _ => fuzz_vector_index_and_spotlight_recall(&data[1..]),
    }
});
