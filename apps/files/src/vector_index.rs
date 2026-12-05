// SPDX-License-Identifier: GPL-3.0-only
//! Privacy-first local quantized Int8 HNSW Semantic Vector Index.
//!
//! Provides:
//! - Scalar Int8 quantization ([`QuantizedVec`]) of L2-normalized embeddings for 4× RAM
//!   reduction with fast integer dot-product cosine similarity
//! - Multi-layer HNSW navigable small-world graph ([`SemanticIndex`]) with configurable `M`
//!   neighbors, `ef_construction`, and `ef_search` beam width
//! - Tombstone deletion, incremental upsert, and optional graph compaction
//! - Deterministic zero-network local text embedder ([`hash_ngrams_embed`]) using signed
//!   character/word n-gram feature hashing + L2 normalization
//!
//! Pure `no_std` + `alloc` module; host-tested via `rustc --edition=2021 --test -D warnings`.

#![cfg_attr(not(test), allow(dead_code))]

#[cfg(test)]
extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

/// Maximum number of HNSW hierarchy layers.
pub const MAX_LAYERS: usize = 16;

/// Default embedding dimension for [`hash_ngrams_embed`].
pub const DEFAULT_EMBED_DIM: usize = 128;

// ---------------------------------------------------------------------------
// Pure no_std f32 math helpers (no libm dependency)
// ---------------------------------------------------------------------------

/// Pure `no_std` square root via bit-level initial guess + 4 Newton-Raphson iterations.
#[inline]
pub fn sqrt_f32(x: f32) -> f32 {
    if x <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    // Fast initial estimate from IEEE-754 exponent halving.
    let mut y = f32::from_bits((x.to_bits() >> 1) + (0x3f80_0000 >> 1));
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y
}

#[inline]
fn round_f32(x: f32) -> f32 {
    if x >= 0.0 {
        (x + 0.5) as i32 as f32
    } else {
        (x - 0.5) as i32 as f32
    }
}

/// L2-normalize an `f32` vector in place. Returns the original L2 norm.
pub fn l2_normalize_in_place(v: &mut [f32]) -> f32 {
    let mut sum_sq = 0.0f32;
    for &x in v.iter() {
        sum_sq += x * x;
    }
    let norm = sqrt_f32(sum_sq);
    if norm > 1e-12 {
        let inv = 1.0 / norm;
        for x in v.iter_mut() {
            *x *= inv;
        }
    }
    norm
}

/// Exact `f32` cosine similarity between two slices of equal length.
pub fn cosine_similarity_f32(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for i in 0..n {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    let denom = sqrt_f32(na) * sqrt_f32(nb);
    if denom <= 1e-12 {
        0.0
    } else {
        (dot / denom).clamp(-1.0, 1.0)
    }
}

// ---------------------------------------------------------------------------
// Scalar Int8 quantization (4× RAM reduction)
// ---------------------------------------------------------------------------

/// Symmetric per-vector Int8 quantized embedding.
///
/// Stores 1 byte per dimension (`i8`) instead of 4 bytes (`f32`), yielding a 4×
/// reduction in vector payload memory while preserving >98% cosine similarity fidelity.
#[derive(Clone, Debug, PartialEq)]
pub struct QuantizedVec {
    /// Quantized components in `[-127, 127]`.
    pub data: Vec<i8>,
    /// Scale factor such that `dequantized[i] ≈ data[i] as f32 * scale`.
    pub scale: f32,
    /// Precomputed `1.0 / ||data||_2` so integer dot-product cosine similarity is
    /// a single `i32` dot product multiplied by `self.inv_q_norm * other.inv_q_norm`.
    pub inv_q_norm: f32,
}

impl QuantizedVec {
    /// L2-normalize `raw` and symmetrically scalar-quantize into `i8` (`[-127, 127]`).
    pub fn from_f32(raw: &[f32]) -> Self {
        let dim = raw.len();
        if dim == 0 {
            return Self {
                data: Vec::new(),
                scale: 0.0,
                inv_q_norm: 0.0,
            };
        }

        // Compute L2 norm first so quantization operates on the unit-normalized vector.
        let mut sum_sq = 0.0f32;
        for &x in raw {
            sum_sq += x * x;
        }
        let norm = sqrt_f32(sum_sq);
        if norm <= 1e-12 {
            return Self {
                data: vec![0i8; dim],
                scale: 0.0,
                inv_q_norm: 0.0,
            };
        }
        let inv_norm = 1.0 / norm;

        // Find max absolute component on the unit vector to utilize full [-127, 127] range.
        let mut max_abs = 0.0f32;
        for &x in raw {
            let ax = (x * inv_norm).abs();
            if ax > max_abs {
                max_abs = ax;
            }
        }
        if max_abs <= 1e-12 {
            return Self {
                data: vec![0i8; dim],
                scale: 0.0,
                inv_q_norm: 0.0,
            };
        }

        let scale = max_abs / 127.0;
        let inv_scale = 127.0 / max_abs;
        let mut data = Vec::with_capacity(dim);
        let mut q_sum_sq: i64 = 0;

        for &x in raw {
            let unit = x * inv_norm;
            let q_f = round_f32(unit * inv_scale).clamp(-127.0, 127.0);
            let q = q_f as i8;
            data.push(q);
            let qi = q as i64;
            q_sum_sq += qi * qi;
        }

        let inv_q_norm = if q_sum_sq > 0 {
            1.0 / sqrt_f32(q_sum_sq as f32)
        } else {
            0.0
        };

        Self {
            data,
            scale,
            inv_q_norm,
        }
    }

    /// Dimensionality of the quantized vector.
    #[inline]
    pub fn dim(&self) -> usize {
        self.data.len()
    }

    /// Approximate `f32` reconstruction of the unit-normalized vector.
    pub fn dequantize(&self) -> Vec<f32> {
        self.data.iter().map(|&q| (q as f32) * self.scale).collect()
    }

    /// Raw integer dot product (`i32`) between two equal-length quantized vectors.
    #[inline]
    pub fn dot_i32(&self, other: &Self) -> i32 {
        let n = self.data.len().min(other.data.len());
        let mut acc: i32 = 0;
        let a = &self.data[..n];
        let b = &other.data[..n];
        // Unroll by 4 for tight inner loop auto-vectorization.
        let chunks = n / 4;
        let mut i = 0;
        while i < chunks * 4 {
            acc += (a[i] as i32) * (b[i] as i32)
                + (a[i + 1] as i32) * (b[i + 1] as i32)
                + (a[i + 2] as i32) * (b[i + 2] as i32)
                + (a[i + 3] as i32) * (b[i + 3] as i32);
            i += 4;
        }
        while i < n {
            acc += (a[i] as i32) * (b[i] as i32);
            i += 1;
        }
        acc
    }

    /// Cosine similarity computed from the integer dot product and precomputed norms.
    #[inline]
    pub fn cosine_similarity(&self, other: &Self) -> f32 {
        if self.inv_q_norm == 0.0 || other.inv_q_norm == 0.0 {
            return 0.0;
        }
        let dot = self.dot_i32(other) as f32;
        (dot * self.inv_q_norm * other.inv_q_norm).clamp(-1.0, 1.0)
    }

    /// Vector payload memory in bytes (`dim * 1`).
    #[inline]
    pub fn payload_bytes(&self) -> usize {
        self.data.len()
    }
}

// ---------------------------------------------------------------------------
// Deterministic zero-network local text embedder (n-gram feature hashing)
// ---------------------------------------------------------------------------

#[inline]
fn fnv1a_hash(domain: u64, bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ domain;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    splitmix64(h)
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[inline]
fn add_hashed_feature(vec: &mut [f32], hash: u64, weight: f32) {
    let dim = vec.len();
    if dim == 0 {
        return;
    }
    let bucket = (hash as usize) % dim;
    let sign = if (hash >> 63) == 0 { 1.0f32 } else { -1.0f32 };
    vec[bucket] += sign * weight;
}

/// Tokenize text into lowercase ASCII words, splitting on punctuation/whitespace
/// and also decomposing `camelCase` boundaries for code-symbol recall.
fn extract_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;

    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            if ch.is_ascii_uppercase() && prev_lower && !cur.is_empty() {
                words.push(cur);
                cur = String::new();
            }
            let lower = ch.to_ascii_lowercase();
            prev_lower = lower.is_ascii_lowercase();
            cur.push(lower);
        } else {
            if !cur.is_empty() {
                words.push(cur);
                cur = String::new();
            }
            prev_lower = false;
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// Deterministic zero-network local text embedder using signed character & word
/// n-gram feature hashing followed by L2 normalization.
///
/// Combines:
/// - Word unigrams (weight `2.2`) for exact term alignment
/// - Word bigrams (weight `1.6`) for phrase semantics
/// - Boundary-padded character 3-grams (weight `1.0`) and 4-grams (weight `0.8`)
///   for morphological / typo-tolerant / fuzzy substring matching
pub fn hash_ngrams_embed(text: &str, dim: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; dim];
    if dim == 0 || text.is_empty() {
        return out;
    }

    let words = extract_words(text);
    if words.is_empty() {
        // Fallback for pure-symbol inputs: hash character 3-grams directly.
        let bytes = text.as_bytes();
        if bytes.len() < 3 {
            let h = fnv1a_hash(0x01, bytes);
            add_hashed_feature(&mut out, h, 1.0);
        } else {
            for win in bytes.windows(3) {
                let h = fnv1a_hash(0x01, win);
                add_hashed_feature(&mut out, h, 1.0);
            }
        }
        l2_normalize_in_place(&mut out);
        return out;
    }

    let mut scratch = Vec::with_capacity(64);
    for (i, w) in words.iter().enumerate() {
        let wb = w.as_bytes();
        // 1. Word unigram
        let h_uni = fnv1a_hash(0x1111_1111_1111_1111, wb);
        add_hashed_feature(&mut out, h_uni, 2.2);

        // 2. Word bigram
        if i + 1 < words.len() {
            scratch.clear();
            scratch.extend_from_slice(wb);
            scratch.push(b' ');
            scratch.extend_from_slice(words[i + 1].as_bytes());
            let h_bi = fnv1a_hash(0x2222_2222_2222_2222, &scratch);
            add_hashed_feature(&mut out, h_bi, 1.6);
        }

        // 3. Boundary-padded character 3-grams and 4-grams
        scratch.clear();
        scratch.push(b'^');
        scratch.extend_from_slice(wb);
        scratch.push(b'$');
        if scratch.len() >= 3 {
            for tri in scratch.windows(3) {
                let h3 = fnv1a_hash(0x3333_3333_3333_3333, tri);
                add_hashed_feature(&mut out, h3, 1.0);
            }
        }
        if scratch.len() >= 4 {
            for quad in scratch.windows(4) {
                let h4 = fnv1a_hash(0x4444_4444_4444_4444, quad);
                add_hashed_feature(&mut out, h4, 0.8);
            }
        }
    }

    l2_normalize_in_place(&mut out);
    out
}

// ---------------------------------------------------------------------------
// Public index data structures
// ---------------------------------------------------------------------------

/// Stored document embedding record inside [`SemanticIndex`].
#[derive(Clone, Debug, PartialEq)]
pub struct DocEmbedding {
    pub doc_id: u64,
    pub key: String,
    pub quantized: QuantizedVec,
}

/// Ranked nearest-neighbor result returned by [`SemanticIndex::search`].
#[derive(Clone, Debug, PartialEq)]
pub struct SearchHit {
    pub doc_id: u64,
    pub key: String,
    pub score: f32,
}

/// Diagnostic and memory-footprint statistics for [`SemanticIndex`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndexStats {
    pub dim: usize,
    pub active_docs: usize,
    pub tombstones: usize,
    pub total_nodes: usize,
    pub max_layer: usize,
    /// Actual `i8` vector payload bytes stored across all nodes.
    pub vector_bytes: usize,
    /// Equivalent `f32` vector payload bytes (`4×` larger).
    pub f32_equivalent_bytes: usize,
}

/// Tuning parameters for [`SemanticIndex`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HnswConfig {
    /// Embedding dimensionality.
    pub dim: usize,
    /// Maximum neighbors per node on layers > 0 (layer 0 allows `2 * m`).
    pub m: usize,
    /// Beam width during graph insertion.
    pub ef_construction: usize,
    /// Default beam width during nearest-neighbor search.
    pub ef_search: usize,
}

impl HnswConfig {
    pub const fn new(dim: usize) -> Self {
        Self {
            dim,
            m: 12,
            ef_construction: 48,
            ef_search: 32,
        }
    }
}

#[derive(Clone, Debug)]
struct HnswNode {
    doc: DocEmbedding,
    deleted: bool,
    /// `neighbors[layer]` holds node indices connected at `layer`.
    neighbors: Vec<Vec<usize>>,
}

/// Ordered candidate entry `(score, node_idx)` for beam search.
#[derive(Clone, Copy, Debug)]
struct Candidate {
    score: f32,
    idx: usize,
}

impl Candidate {
    fn cmp_desc(&self, other: &Self) -> Ordering {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| self.idx.cmp(&other.idx))
    }
}

// ---------------------------------------------------------------------------
// Multi-layer HNSW SemanticIndex
// ---------------------------------------------------------------------------

/// Privacy-first local quantized Int8 HNSW semantic vector index.
#[derive(Clone, Debug)]
pub struct SemanticIndex {
    config: HnswConfig,
    nodes: Vec<HnswNode>,
    id_to_node: BTreeMap<u64, usize>,
    key_to_id: BTreeMap<String, u64>,
    entry_point: Option<usize>,
    max_layer: usize,
    active_docs: usize,
    tombstones: usize,
    insert_seq: u64,
}

impl SemanticIndex {
    /// Create a new empty index with default HNSW hyperparameters (`M=12`, `ef_search=32`).
    pub fn new(dim: usize) -> Self {
        Self::with_config(HnswConfig::new(dim))
    }

    /// Create a new empty index with explicit [`HnswConfig`].
    pub fn with_config(mut config: HnswConfig) -> Self {
        if config.m < 2 {
            config.m = 2;
        }
        if config.ef_construction < config.m {
            config.ef_construction = config.m;
        }
        if config.ef_search < 1 {
            config.ef_search = 1;
        }
        Self {
            config,
            nodes: Vec::new(),
            id_to_node: BTreeMap::new(),
            key_to_id: BTreeMap::new(),
            entry_point: None,
            max_layer: 0,
            active_docs: 0,
            tombstones: 0,
            insert_seq: 0,
        }
    }

    pub fn config(&self) -> HnswConfig {
        self.config
    }

    pub fn dim(&self) -> usize {
        self.config.dim
    }

    pub fn len(&self) -> usize {
        self.active_docs
    }

    pub fn is_empty(&self) -> bool {
        self.active_docs == 0
    }

    /// Return current memory & graph statistics.
    pub fn stats(&self) -> IndexStats {
        let vector_bytes: usize = self.nodes.iter().map(|n| n.doc.quantized.payload_bytes()).sum();
        IndexStats {
            dim: self.config.dim,
            active_docs: self.active_docs,
            tombstones: self.tombstones,
            total_nodes: self.nodes.len(),
            max_layer: self.max_layer,
            vector_bytes,
            f32_equivalent_bytes: vector_bytes.saturating_mul(4),
        }
    }

    /// Look up an active document's stored embedding by `doc_id`.
    pub fn get(&self, doc_id: u64) -> Option<&DocEmbedding> {
        let &idx = self.id_to_node.get(&doc_id)?;
        let node = self.nodes.get(idx)?;
        if node.deleted {
            None
        } else {
            Some(&node.doc)
        }
    }

    /// Look up an active document ID by its string key.
    pub fn id_for_key(&self, key: &str) -> Option<u64> {
        self.key_to_id.get(key).copied()
    }

    /// Compute cosine similarity between an active document and a quantized query vector.
    pub fn score_doc(&self, doc_id: u64, query_q: &QuantizedVec) -> Option<f32> {
        self.get(doc_id).map(|d| d.quantized.cosine_similarity(query_q))
    }

    /// Deterministic geometric HNSW layer assignment: `P(level >= l) = M^{-l}`.
    fn assign_level(&self, doc_id: u64, seq: u64) -> usize {
        let mut rng = splitmix64(doc_id ^ seq.wrapping_mul(0x517c_c1b7_2722_0a95));
        let m_u64 = self.config.m as u64;
        let mut level = 0usize;
        while level + 1 < MAX_LAYERS {
            if rng % m_u64 == 0 {
                level += 1;
                rng = splitmix64(rng);
            } else {
                break;
            }
        }
        level
    }

    /// Incremental upsert of a document with an explicit `f32` embedding.
    ///
    /// If `doc_id` already exists, the old node is tombstoned (preserving HNSW routing
    /// connectivity) and replaced with the newly quantized node.
    /// Returns `false` if `embedding.len() != self.dim()`.
    pub fn upsert(&mut self, doc_id: u64, key: impl Into<String>, embedding: &[f32]) -> bool {
        if embedding.len() != self.config.dim {
            return false;
        }
        let key_str = key.into();
        let quantized = QuantizedVec::from_f32(embedding);
        self.upsert_quantized(doc_id, key_str, quantized);
        true
    }

    /// Convenience upsert that embeds `text` locally using [`hash_ngrams_embed`].
    pub fn upsert_text(&mut self, doc_id: u64, key: impl Into<String>, text: &str) -> bool {
        let emb = hash_ngrams_embed(text, self.config.dim);
        self.upsert(doc_id, key, &emb)
    }

    /// Insert or update a pre-quantized document embedding into the HNSW graph.
    pub fn upsert_quantized(&mut self, doc_id: u64, key: String, quantized: QuantizedVec) {
        // Tombstone any previous active node for this doc_id or colliding key.
        if self.id_to_node.contains_key(&doc_id) {
            self.delete(doc_id);
        }
        if let Some(&old_id) = self.key_to_id.get(&key) {
            if old_id != doc_id {
                self.delete(old_id);
            }
        }

        let seq = self.insert_seq;
        self.insert_seq = self.insert_seq.wrapping_add(1);
        let target_level = self.assign_level(doc_id, seq);

        let new_idx = self.nodes.len();
        let mut neighbors = Vec::with_capacity(target_level + 1);
        for _ in 0..=target_level {
            neighbors.push(Vec::new());
        }

        self.nodes.push(HnswNode {
            doc: DocEmbedding {
                doc_id,
                key: key.clone(),
                quantized,
            },
            deleted: false,
            neighbors,
        });
        self.id_to_node.insert(doc_id, new_idx);
        self.key_to_id.insert(key, doc_id);
        self.active_docs += 1;

        let Some(mut ep) = self.entry_point else {
            self.entry_point = Some(new_idx);
            self.max_layer = target_level;
            return;
        };

        // Phase 1: Greedy descent from max_layer down to target_level + 1.
        let mut cur_layer = self.max_layer;
        while cur_layer > target_level {
            ep = self.greedy_search_layer(&self.nodes[new_idx].doc.quantized, ep, cur_layer);
            cur_layer -= 1;
        }

        // Phase 2: Beam search and bidirectional linking on layers min(target_level, max_layer)..=0.
        let top_connect = target_level.min(self.max_layer);
        for layer in (0..=top_connect).rev() {
            let candidates = self.search_layer_internal(
                &self.nodes[new_idx].doc.quantized,
                ep,
                self.config.ef_construction,
                layer,
            );

            let m_limit = if layer == 0 {
                self.config.m * 2
            } else {
                self.config.m
            };

            // Pick up to m_limit best neighbors (excluding self).
            let selected: Vec<usize> = candidates
                .iter()
                .filter(|c| c.idx != new_idx)
                .take(m_limit)
                .map(|c| c.idx)
                .collect();

            self.nodes[new_idx].neighbors[layer] = selected.clone();

            for &nb in &selected {
                if !self.nodes[nb].neighbors[layer].contains(&new_idx) {
                    self.nodes[nb].neighbors[layer].push(new_idx);
                }
                if self.nodes[nb].neighbors[layer].len() > m_limit {
                    self.prune_neighbors(nb, layer, m_limit);
                }
            }

            if let Some(best) = candidates.first() {
                ep = best.idx;
            }
        }

        if target_level > self.max_layer {
            self.max_layer = target_level;
            self.entry_point = Some(new_idx);
        }
    }

    /// Tombstone-delete a document by `doc_id`. Returns `true` if it was active.
    pub fn delete(&mut self, doc_id: u64) -> bool {
        let Some(idx) = self.id_to_node.remove(&doc_id) else {
            return false;
        };
        let node = &mut self.nodes[idx];
        if node.deleted {
            return false;
        }
        node.deleted = true;
        self.key_to_id.remove(&node.doc.key);
        self.active_docs = self.active_docs.saturating_sub(1);
        self.tombstones += 1;
        true
    }

    /// Tombstone-delete a document by its string `key`. Returns `true` if it was active.
    pub fn delete_by_key(&mut self, key: &str) -> bool {
        let Some(doc_id) = self.key_to_id.get(key).copied() else {
            return false;
        };
        self.delete(doc_id)
    }

    /// Rebuild the HNSW graph keeping only active (non-tombstoned) documents,
    /// reclaiming all tombstone memory.
    pub fn compact(&mut self) {
        if self.tombstones == 0 {
            return;
        }
        let active: Vec<DocEmbedding> = self
            .nodes
            .iter()
            .filter(|n| !n.deleted)
            .map(|n| n.doc.clone())
            .collect();

        let mut fresh = Self::with_config(self.config);
        for doc in active {
            fresh.upsert_quantized(doc.doc_id, doc.key, doc.quantized);
        }
        *self = fresh;
    }

    /// Search for the `top_k` most similar active documents using the default `ef_search`.
    pub fn search(&self, query: &[f32], top_k: usize) -> Vec<SearchHit> {
        self.search_with_ef(query, top_k, self.config.ef_search)
    }

    /// Search using a text query embedded locally via [`hash_ngrams_embed`].
    pub fn search_text(&self, query_text: &str, top_k: usize) -> Vec<SearchHit> {
        let emb = hash_ngrams_embed(query_text, self.config.dim);
        self.search(&emb, top_k)
    }

    /// Search for the `top_k` most similar active documents with an explicit `ef_search` beam.
    pub fn search_with_ef(&self, query: &[f32], top_k: usize, ef_search: usize) -> Vec<SearchHit> {
        if top_k == 0 || self.active_docs == 0 || query.len() != self.config.dim {
            return Vec::new();
        }
        let query_q = QuantizedVec::from_f32(query);
        self.search_quantized(&query_q, top_k, ef_search)
    }

    /// Search using a pre-quantized query vector.
    pub fn search_quantized(
        &self,
        query_q: &QuantizedVec,
        top_k: usize,
        ef_search: usize,
    ) -> Vec<SearchHit> {
        if top_k == 0 || self.active_docs == 0 || query_q.dim() != self.config.dim {
            return Vec::new();
        }
        let Some(mut ep) = self.entry_point else {
            return Vec::new();
        };

        // Greedy descent from max_layer down to layer 1.
        for layer in (1..=self.max_layer).rev() {
            ep = self.greedy_search_layer(query_q, ep, layer);
        }

        // Expand beam width slightly when tombstones exist so enough live docs are found.
        let ef = ef_search
            .max(top_k.saturating_mul(2))
            .saturating_add(self.tombstones.min(64));
        let candidates = self.search_layer_internal(query_q, ep, ef, 0);

        let mut hits: Vec<SearchHit> = candidates
            .into_iter()
            .filter_map(|c| {
                let node = &self.nodes[c.idx];
                if node.deleted {
                    None
                } else {
                    Some(SearchHit {
                        doc_id: node.doc.doc_id,
                        key: node.doc.key.clone(),
                        score: c.score,
                    })
                }
            })
            .collect();

        // Safeguard: if heavy tombstoning isolated a graph component and fewer than
        // min(top_k, active_docs) live hits were reached, scan remaining active nodes.
        let target_count = top_k.min(self.active_docs);
        if hits.len() < target_count {
            let mut seen: BTreeSet<u64> = hits.iter().map(|h| h.doc_id).collect();
            for node in &self.nodes {
                if !node.deleted && seen.insert(node.doc.doc_id) {
                    hits.push(SearchHit {
                        doc_id: node.doc.doc_id,
                        key: node.doc.key.clone(),
                        score: node.doc.quantized.cosine_similarity(query_q),
                    });
                }
            }
        }

        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.doc_id.cmp(&b.doc_id))
        });
        hits.truncate(top_k);
        hits
    }

    fn greedy_search_layer(&self, query_q: &QuantizedVec, mut cur: usize, layer: usize) -> usize {
        let mut best_score = self.nodes[cur].doc.quantized.cosine_similarity(query_q);
        loop {
            let mut improved = false;
            if layer < self.nodes[cur].neighbors.len() {
                for &nb in &self.nodes[cur].neighbors[layer] {
                    let s = self.nodes[nb].doc.quantized.cosine_similarity(query_q);
                    if s > best_score {
                        best_score = s;
                        cur = nb;
                        improved = true;
                    }
                }
            }
            if !improved {
                break;
            }
        }
        cur
    }

    /// Beam search on a single HNSW `layer`, returning up to `ef` candidates sorted
    /// descending by similarity.
    fn search_layer_internal(
        &self,
        query_q: &QuantizedVec,
        entry: usize,
        ef: usize,
        layer: usize,
    ) -> Vec<Candidate> {
        let ef = ef.max(1);
        let entry_score = self.nodes[entry].doc.quantized.cosine_similarity(query_q);
        let entry_cand = Candidate {
            score: entry_score,
            idx: entry,
        };

        let mut visited = vec![false; self.nodes.len()];
        visited[entry] = true;

        // `frontier`: unexpanded candidates, kept sorted ascending so `.pop()` gives best.
        let mut frontier: Vec<Candidate> = vec![entry_cand];
        // `best`: top-ef discovered candidates, kept sorted descending by score.
        let mut best: Vec<Candidate> = vec![entry_cand];

        while let Some(cur) = frontier.pop() {
            let worst_best = best.last().map(|c| c.score).unwrap_or(f32::NEG_INFINITY);
            if best.len() >= ef && cur.score < worst_best {
                break;
            }
            if layer >= self.nodes[cur.idx].neighbors.len() {
                continue;
            }
            for &nb in &self.nodes[cur.idx].neighbors[layer] {
                if visited[nb] {
                    continue;
                }
                visited[nb] = true;
                let s = self.nodes[nb].doc.quantized.cosine_similarity(query_q);
                let worst = best.last().map(|c| c.score).unwrap_or(f32::NEG_INFINITY);
                if best.len() < ef || s > worst {
                    let cand = Candidate { score: s, idx: nb };
                    // Insert into `best` (descending).
                    let pos = best
                        .binary_search_by(|x| x.cmp_desc(&cand))
                        .unwrap_or_else(|e| e);
                    best.insert(pos, cand);
                    if best.len() > ef {
                        best.pop();
                    }
                    // Insert into `frontier` (ascending so pop yields highest score).
                    let fpos = frontier
                        .binary_search_by(|x| cand.cmp_desc(x))
                        .unwrap_or_else(|e| e);
                    frontier.insert(fpos, cand);
                }
            }
        }

        best
    }

    fn prune_neighbors(&mut self, node_idx: usize, layer: usize, m_limit: usize) {
        let nb_list = &self.nodes[node_idx].neighbors[layer];
        let mut scored: Vec<Candidate> = nb_list
            .iter()
            .map(|&nb| Candidate {
                score: self.nodes[node_idx]
                    .doc
                    .quantized
                    .cosine_similarity(&self.nodes[nb].doc.quantized),
                idx: nb,
            })
            .collect();
        scored.sort_by(|a, b| a.cmp_desc(b));
        scored.truncate(m_limit);
        self.nodes[node_idx].neighbors[layer] = scored.into_iter().map(|c| c.idx).collect();
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    /// Deterministic pseudo-random unit vector generator for recall benchmarks.
    fn synthetic_vec(seed: u64, dim: usize) -> Vec<f32> {
        let mut s = seed;
        let mut v = Vec::with_capacity(dim);
        for _ in 0..dim {
            s = splitmix64(s);
            // Map to [-1.0, 1.0]
            let u = ((s >> 40) as f32) / ((1u32 << 24) as f32) * 2.0 - 1.0;
            v.push(u);
        }
        l2_normalize_in_place(&mut v);
        v
    }

    #[test]
    fn int8_quantization_4x_ram_reduction_and_high_cosine_fidelity() {
        let dim = 128;
        let mut idx = SemanticIndex::new(dim);
        for i in 0..40u64 {
            let v = synthetic_vec(1000 + i, dim);
            assert!(idx.upsert(i, format!("doc_{}", i), &v));
        }

        let stats = idx.stats();
        assert_eq!(stats.active_docs, 40);
        assert_eq!(stats.tombstones, 0);
        assert_eq!(stats.vector_bytes, 40 * dim);
        assert_eq!(stats.f32_equivalent_bytes, 40 * dim * 4);
        assert_eq!(stats.f32_equivalent_bytes / stats.vector_bytes, 4);

        // Verify cosine similarity error between f32 and Int8 is tiny (< 0.02).
        for i in 0..20u64 {
            let a = synthetic_vec(5000 + i, dim);
            let b = synthetic_vec(6000 + i, dim);
            let f32_cos = cosine_similarity_f32(&a, &b);
            let qa = QuantizedVec::from_f32(&a);
            let qb = QuantizedVec::from_f32(&b);
            let q_cos = qa.cosine_similarity(&qb);
            let err = (f32_cos - q_cos).abs();
            assert!(
                err < 0.02,
                "quantization cosine error too high: f32={} i8={} err={}",
                f32_cos,
                q_cos,
                err
            );
        }
    }

    #[test]
    fn int8_quantization_exceeds_95_percent_top1_parity_with_f32() {
        let dim = 96;
        let corpus_size = 120usize;
        let mut corpus: Vec<Vec<f32>> = Vec::with_capacity(corpus_size);
        let mut index = SemanticIndex::with_config(HnswConfig {
            dim,
            m: 16,
            ef_construction: 64,
            ef_search: 48,
        });

        for i in 0..corpus_size {
            let v = synthetic_vec(10_000 + i as u64, dim);
            index.upsert(i as u64, format!("/corpus/{}.txt", i), &v);
            corpus.push(v);
        }

        // Generate 60 noisy queries derived from random corpus items and check
        // top-1 parity between exact f32 brute-force and Int8 HNSW search.
        let num_queries = 60usize;
        let mut exact_matches = 0usize;

        for q_idx in 0..num_queries {
            let base_id = (q_idx * 2) % corpus_size;
            let noise = synthetic_vec(90_000 + q_idx as u64, dim);
            let mut query: Vec<f32> = corpus[base_id]
                .iter()
                .zip(noise.iter())
                .map(|(&c, &n)| c * 0.88 + n * 0.12)
                .collect();
            l2_normalize_in_place(&mut query);

            // Exact f32 brute-force top-1
            let (f32_best_id, _) = corpus
                .iter()
                .enumerate()
                .map(|(id, doc)| (id as u64, cosine_similarity_f32(&query, doc)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap();

            // Int8 HNSW top-1
            let hits = index.search(&query, 1);
            assert_eq!(hits.len(), 1);
            if hits[0].doc_id == f32_best_id {
                exact_matches += 1;
            }
        }

        let parity_pct = (exact_matches * 100) / num_queries;
        assert!(
            parity_pct > 95,
            "expected >95% top-1 parity with f32, got {}% ({}/{})",
            parity_pct,
            exact_matches,
            num_queries
        );
    }

    #[test]
    fn hnsw_search_tombstone_deletion_upsert_and_compaction() {
        let dim = 64;
        let mut idx = SemanticIndex::new(dim);

        let docs = [
            (1, "/notes/rust_borrow_checker.md", "rust ownership lifetimes borrow checker memory safety"),
            (2, "/notes/kernel_paging.md", "x86_64 page tables virtual memory cr3 tlb flush"),
            (3, "/notes/recipes.md", "sourdough bread starter fermentation flour water salt"),
            (4, "/notes/gpu_shaders.md", "vulkan spirv compute shader framebuffer simd rasterizer"),
            (5, "/notes/audio_dsp.md", "biquad filter reverb synthesizer wavetable fft spectrum"),
        ];

        for (id, path, text) in docs {
            assert!(idx.upsert_text(id, path, text));
        }
        assert_eq!(idx.len(), 5);

        // Query should rank Rust doc #1 first
        let hits = idx.search_text("borrow checker memory safety rust", 3);
        assert_eq!(hits[0].doc_id, 1);
        assert_eq!(hits[0].key, "/notes/rust_borrow_checker.md");

        // Tombstone-delete doc #1: it must never appear in results
        assert!(idx.delete(1));
        assert!(!idx.delete(1)); // idempotent
        assert_eq!(idx.len(), 4);
        assert_eq!(idx.stats().tombstones, 1);
        assert!(idx.get(1).is_none());

        let hits_after_del = idx.search_text("borrow checker memory safety rust", 5);
        assert!(hits_after_del.iter().all(|h| h.doc_id != 1));
        assert_eq!(hits_after_del.len(), 4);

        // Incremental upsert of doc #2 with new content (replaces old vector via tombstone)
        assert!(idx.upsert_text(
            2,
            "/notes/kernel_paging.md",
            "sourdough artisan loaf yeast baking oven crust"
        ));
        assert_eq!(idx.len(), 4);
        assert_eq!(idx.stats().tombstones, 2);

        let bread_hits = idx.search_text("sourdough bread baking oven", 2);
        let top2: Vec<u64> = bread_hits.iter().map(|h| h.doc_id).collect();
        assert!(top2.contains(&2) && top2.contains(&3));

        // Compact reclaims all tombstones while preserving active docs & search quality
        idx.compact();
        assert_eq!(idx.stats().tombstones, 0);
        assert_eq!(idx.stats().total_nodes, 4);
        assert_eq!(idx.len(), 4);
        let gpu_hits = idx.search_text("vulkan compute shader", 1);
        assert_eq!(gpu_hits[0].doc_id, 4);
    }

    #[test]
    fn hash_ngrams_embed_is_deterministic_and_handles_fuzzy_typos() {
        let a1 = hash_ngrams_embed("Quarterly Financial Report 2026", 128);
        let a2 = hash_ngrams_embed("Quarterly Financial Report 2026", 128);
        assert_eq!(a1, a2, "embedder must be 100% deterministic");

        // Fuzzy typo & morphological variant should have much higher similarity than unrelated text
        let typo = hash_ngrams_embed("quaterly financal reports", 128);
        let unrelated = hash_ngrams_embed("kubernetes container pod orchestration", 128);

        let sim_typo = cosine_similarity_f32(&a1, &typo);
        let sim_unrelated = cosine_similarity_f32(&a1, &unrelated);
        assert!(
            sim_typo > sim_unrelated + 0.25,
            "expected fuzzy similarity ({}) >> unrelated ({})",
            sim_typo,
            sim_unrelated
        );

        // CamelCase code symbol splitting
        let sym = hash_ngrams_embed("SemanticVectorIndex", 128);
        let words = hash_ngrams_embed("semantic vector index", 128);
        assert!(
            cosine_similarity_f32(&sym, &words) > 0.85,
            "camelCase symbol should align closely with spaced words"
        );
    }

    #[test]
    fn dimension_mismatch_and_empty_index_edge_cases() {
        let mut idx = SemanticIndex::new(32);
        assert!(idx.is_empty());
        assert!(idx.search(&[0.0; 32], 5).is_empty());
        assert!(!idx.upsert(1, "bad_dim", &[1.0; 16]));
        assert!(idx.is_empty());

        // Zero vector quantization should not produce NaN
        let qz = QuantizedVec::from_f32(&[0.0; 32]);
        assert_eq!(qz.cosine_similarity(&qz), 0.0);
        assert!(!qz.cosine_similarity(&qz).is_nan());
    }
}
