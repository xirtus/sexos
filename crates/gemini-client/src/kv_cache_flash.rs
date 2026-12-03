//! Paged KV-Cache with prefix sharing, sliding-window eviction, optional Int8
//! quantization, and numerically stable online-softmax Grouped-Query
//! FlashAttention-lite (`gqa_flash_attention`).
//!
//! Designed for `#![no_std]` + `alloc` environments with O(1) auxiliary memory
//! in sequence length during attention.

use alloc::vec;
use alloc::vec::Vec;
use libm::{expf, sqrtf};

/// Storage precision mode for KV-cache blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvQuantMode {
    /// Full 32-bit floating-point storage.
    F32,
    /// Symmetric per-head-per-slot Int8 quantization (`val = q * scale`).
    Int8,
}

/// Errors returned by [`PagedKvCache`] operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvCacheError {
    /// Invalid configuration parameter (e.g., zero dimension or block size).
    InvalidConfig,
    /// Layer index out of bounds.
    InvalidLayer,
    /// Sequence ID does not exist or was released.
    InvalidSequence,
    /// Provided K or V slice length does not match `n_kv_heads * head_dim`.
    DimensionMismatch,
    /// Memory budget is too small to hold even a single KV block.
    OutOfMemory,
}

/// A single fixed-capacity block of key/value vectors for one transformer layer.
///
/// Each block stores up to `block_size` token slots, each containing
/// `n_kv_heads * head_dim` elements for K and the same for V.
#[derive(Debug, Clone)]
pub struct KvBlock {
    pub block_id: u64,
    pub block_size: usize,
    pub n_kv_heads: usize,
    pub head_dim: usize,
    pub quant_mode: KvQuantMode,
    /// Number of populated token slots in `0..=block_size`.
    pub len: usize,
    /// Reference count for prefix sharing across sequences (copy-on-write when > 1).
    pub ref_count: usize,
    /// FNV-1a content hash updated as slots are appended, useful for prefix matching.
    pub prefix_hash: u64,
    k_f32: Vec<f32>,
    v_f32: Vec<f32>,
    k_i8: Vec<i8>,
    v_i8: Vec<i8>,
    /// Per-(slot, kv_head) dequantization scales for `KvQuantMode::Int8`.
    k_scales: Vec<f32>,
    v_scales: Vec<f32>,
}

impl KvBlock {
    /// Allocates a new empty `KvBlock` with `ref_count = 1`.
    pub fn new(
        block_id: u64,
        block_size: usize,
        n_kv_heads: usize,
        head_dim: usize,
        quant_mode: KvQuantMode,
    ) -> Self {
        let total_elems = block_size * n_kv_heads * head_dim;
        let total_scales = block_size * n_kv_heads;
        let (k_f32, v_f32, k_i8, v_i8, k_scales, v_scales) = match quant_mode {
            KvQuantMode::F32 => (
                vec![0.0; total_elems],
                vec![0.0; total_elems],
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ),
            KvQuantMode::Int8 => (
                Vec::new(),
                Vec::new(),
                vec![0; total_elems],
                vec![0; total_elems],
                vec![0.0; total_scales],
                vec![0.0; total_scales],
            ),
        };
        Self {
            block_id,
            block_size,
            n_kv_heads,
            head_dim,
            quant_mode,
            len: 0,
            ref_count: 1,
            prefix_hash: 0xcbf29ce484222325,
            k_f32,
            v_f32,
            k_i8,
            v_i8,
            k_scales,
            v_scales,
        }
    }

    /// Returns true if the block has no remaining token slots.
    #[inline]
    pub fn is_full(&self) -> bool {
        self.len >= self.block_size
    }

    /// Exact payload memory footprint of this block in bytes.
    pub fn byte_size(&self) -> usize {
        Self::block_byte_size(self.block_size, self.n_kv_heads, self.head_dim, self.quant_mode)
    }

    /// Computes the payload memory footprint in bytes for a block with the given shape.
    pub fn block_byte_size(
        block_size: usize,
        n_kv_heads: usize,
        head_dim: usize,
        quant_mode: KvQuantMode,
    ) -> usize {
        let total_elems = block_size * n_kv_heads * head_dim;
        match quant_mode {
            KvQuantMode::F32 => total_elems * core::mem::size_of::<f32>() * 2,
            KvQuantMode::Int8 => {
                let data_bytes = total_elems * core::mem::size_of::<i8>() * 2;
                let scale_bytes = block_size * n_kv_heads * core::mem::size_of::<f32>() * 2;
                data_bytes + scale_bytes
            }
        }
    }

    /// Appends one token's K and V vectors (each of length `n_kv_heads * head_dim`).
    ///
    /// Returns `false` if the block is already full.
    pub fn push_token(&mut self, k: &[f32], v: &[f32]) -> bool {
        if self.is_full() {
            return false;
        }
        let stride = self.n_kv_heads * self.head_dim;
        debug_assert_eq!(k.len(), stride);
        debug_assert_eq!(v.len(), stride);

        let slot = self.len;
        let base = slot * stride;

        // Update FNV-1a prefix hash over quantized/raw representations for prefix matching.
        let mut h = self.prefix_hash;
        for &val in k.iter().chain(v.iter()) {
            let bits = val.to_bits();
            h ^= bits as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        self.prefix_hash = h;

        match self.quant_mode {
            KvQuantMode::F32 => {
                self.k_f32[base..base + stride].copy_from_slice(k);
                self.v_f32[base..base + stride].copy_from_slice(v);
            }
            KvQuantMode::Int8 => {
                for head in 0..self.n_kv_heads {
                    let h_off = head * self.head_dim;
                    let dst_off = base + h_off;
                    let scale_idx = slot * self.n_kv_heads + head;

                    let (ks, vs) = (
                        quantize_slice_i8(
                            &k[h_off..h_off + self.head_dim],
                            &mut self.k_i8[dst_off..dst_off + self.head_dim],
                        ),
                        quantize_slice_i8(
                            &v[h_off..h_off + self.head_dim],
                            &mut self.v_i8[dst_off..dst_off + self.head_dim],
                        ),
                    );
                    self.k_scales[scale_idx] = ks;
                    self.v_scales[scale_idx] = vs;
                }
            }
        }

        self.len += 1;
        true
    }

    /// Computes dot product between `q_head` (`[head_dim]`) and the cached key
    /// at `(slot, kv_head)` without allocating.
    #[inline]
    pub fn dot_k(&self, slot: usize, kv_head: usize, q_head: &[f32]) -> f32 {
        let base = (slot * self.n_kv_heads + kv_head) * self.head_dim;
        match self.quant_mode {
            KvQuantMode::F32 => {
                let k_slice = &self.k_f32[base..base + self.head_dim];
                let mut sum = 0.0f32;
                for d in 0..self.head_dim {
                    sum += q_head[d] * k_slice[d];
                }
                sum
            }
            KvQuantMode::Int8 => {
                let k_slice = &self.k_i8[base..base + self.head_dim];
                let scale = self.k_scales[slot * self.n_kv_heads + kv_head];
                let mut sum = 0.0f32;
                for d in 0..self.head_dim {
                    sum += q_head[d] * (k_slice[d] as f32);
                }
                sum * scale
            }
        }
    }

    /// Accumulates `weight * V[slot, kv_head]` into `acc` (`[head_dim]`) without allocating.
    #[inline]
    pub fn accum_v(&self, slot: usize, kv_head: usize, weight: f32, acc: &mut [f32]) {
        let base = (slot * self.n_kv_heads + kv_head) * self.head_dim;
        match self.quant_mode {
            KvQuantMode::F32 => {
                let v_slice = &self.v_f32[base..base + self.head_dim];
                for d in 0..self.head_dim {
                    acc[d] += weight * v_slice[d];
                }
            }
            KvQuantMode::Int8 => {
                let v_slice = &self.v_i8[base..base + self.head_dim];
                let scale = self.v_scales[slot * self.n_kv_heads + kv_head] * weight;
                for d in 0..self.head_dim {
                    acc[d] += scale * (v_slice[d] as f32);
                }
            }
        }
    }

    /// Reads the dequantized K vector at `(slot, kv_head)` into `out`.
    pub fn read_k(&self, slot: usize, kv_head: usize, out: &mut [f32]) {
        let base = (slot * self.n_kv_heads + kv_head) * self.head_dim;
        match self.quant_mode {
            KvQuantMode::F32 => {
                out[..self.head_dim].copy_from_slice(&self.k_f32[base..base + self.head_dim]);
            }
            KvQuantMode::Int8 => {
                let scale = self.k_scales[slot * self.n_kv_heads + kv_head];
                let src = &self.k_i8[base..base + self.head_dim];
                for d in 0..self.head_dim {
                    out[d] = (src[d] as f32) * scale;
                }
            }
        }
    }

    /// Reads the dequantized V vector at `(slot, kv_head)` into `out`.
    pub fn read_v(&self, slot: usize, kv_head: usize, out: &mut [f32]) {
        let base = (slot * self.n_kv_heads + kv_head) * self.head_dim;
        match self.quant_mode {
            KvQuantMode::F32 => {
                out[..self.head_dim].copy_from_slice(&self.v_f32[base..base + self.head_dim]);
            }
            KvQuantMode::Int8 => {
                let scale = self.v_scales[slot * self.n_kv_heads + kv_head];
                let src = &self.v_i8[base..base + self.head_dim];
                for d in 0..self.head_dim {
                    out[d] = (src[d] as f32) * scale;
                }
            }
        }
    }
}

/// Symmetric absmax quantization into `i8` (`[-127, 127]`), returning the scale.
#[inline]
fn quantize_slice_i8(src: &[f32], dst: &mut [i8]) -> f32 {
    let mut absmax = 0.0f32;
    for &x in src {
        let ax = x.abs();
        if ax > absmax {
            absmax = ax;
        }
    }
    if absmax == 0.0 {
        for q in dst.iter_mut() {
            *q = 0;
        }
        return 0.0;
    }
    let scale = absmax / 127.0;
    let inv_scale = 127.0 / absmax;
    for (q, &x) in dst.iter_mut().zip(src.iter()) {
        let scaled = x * inv_scale;
        let rounded = if scaled >= 0.0 {
            (scaled + 0.5) as i32
        } else {
            (scaled - 0.5) as i32
        };
        *q = rounded.clamp(-127, 127) as i8;
    }
    scale
}

/// Per-sequence page table across all transformer layers.
#[derive(Debug, Clone)]
struct SequenceState {
    active: bool,
    /// `layer_blocks[layer]` is an ordered list of physical block indices in the pool.
    layer_blocks: Vec<Vec<usize>>,
    /// Total tokens evicted from each layer via sliding-window / budget eviction.
    evicted_tokens: Vec<usize>,
}

/// Block-allocated Paged KV-Cache supporting:
/// - Multi-layer GQA storage (`F32` or `Int8`)
/// - Prefix sharing across forked sequences with reference-counted copy-on-write blocks
/// - Sliding-window eviction (`window_size`)
/// - Strict memory-budget cap (`max_memory_bytes`)
#[derive(Debug)]
pub struct PagedKvCache {
    n_layers: usize,
    n_kv_heads: usize,
    head_dim: usize,
    block_size: usize,
    quant_mode: KvQuantMode,
    max_memory_bytes: usize,
    window_size: Option<usize>,
    next_block_id: u64,
    /// Physical block pool; `None` entries are free slots.
    pool: Vec<Option<KvBlock>>,
    free_list: Vec<usize>,
    live_blocks: usize,
    sequences: Vec<SequenceState>,
}

impl PagedKvCache {
    /// Creates a new `PagedKvCache` with default sequence `0` active.
    pub fn new(
        n_layers: usize,
        n_kv_heads: usize,
        head_dim: usize,
        block_size: usize,
        quant_mode: KvQuantMode,
        max_memory_bytes: usize,
        window_size: Option<usize>,
    ) -> Result<Self, KvCacheError> {
        if n_layers == 0 || n_kv_heads == 0 || head_dim == 0 || block_size == 0 {
            return Err(KvCacheError::InvalidConfig);
        }
        if let Some(w) = window_size {
            if w == 0 {
                return Err(KvCacheError::InvalidConfig);
            }
        }
        let block_bytes = KvBlock::block_byte_size(block_size, n_kv_heads, head_dim, quant_mode);
        if max_memory_bytes < block_bytes {
            return Err(KvCacheError::OutOfMemory);
        }

        let seq0 = SequenceState {
            active: true,
            layer_blocks: (0..n_layers).map(|_| Vec::new()).collect(),
            evicted_tokens: vec![0; n_layers],
        };

        Ok(Self {
            n_layers,
            n_kv_heads,
            head_dim,
            block_size,
            quant_mode,
            max_memory_bytes,
            window_size,
            next_block_id: 1,
            pool: Vec::new(),
            free_list: Vec::new(),
            live_blocks: 0,
            sequences: vec![seq0],
        })
    }

    #[inline]
    pub fn n_layers(&self) -> usize {
        self.n_layers
    }

    #[inline]
    pub fn n_kv_heads(&self) -> usize {
        self.n_kv_heads
    }

    #[inline]
    pub fn head_dim(&self) -> usize {
        self.head_dim
    }

    #[inline]
    pub fn block_size(&self) -> usize {
        self.block_size
    }

    #[inline]
    pub fn quant_mode(&self) -> KvQuantMode {
        self.quant_mode
    }

    #[inline]
    pub fn max_memory_bytes(&self) -> usize {
        self.max_memory_bytes
    }

    #[inline]
    pub fn window_size(&self) -> Option<usize> {
        self.window_size
    }

    /// Bytes per allocated physical block.
    #[inline]
    pub fn block_byte_size(&self) -> usize {
        KvBlock::block_byte_size(
            self.block_size,
            self.n_kv_heads,
            self.head_dim,
            self.quant_mode,
        )
    }

    /// Current memory consumed by live physical blocks in bytes.
    #[inline]
    pub fn memory_bytes(&self) -> usize {
        self.live_blocks * self.block_byte_size()
    }

    /// Number of currently allocated physical blocks in the pool.
    #[inline]
    pub fn live_block_count(&self) -> usize {
        self.live_blocks
    }

    /// Number of physical blocks currently shared by more than one sequence (`ref_count > 1`).
    pub fn shared_block_count(&self) -> usize {
        self.pool
            .iter()
            .filter_map(|slot| slot.as_ref())
            .filter(|b| b.ref_count > 1)
            .count()
    }

    /// Number of active tokens currently cached in `layer` for default sequence `0`.
    pub fn seq_len(&self, layer: usize) -> usize {
        self.seq_len_for(0, layer)
    }

    /// Number of active tokens currently cached in `layer` for `seq_id`.
    pub fn seq_len_for(&self, seq_id: usize, layer: usize) -> usize {
        let Some(seq) = self.sequences.get(seq_id).filter(|s| s.active) else {
            return 0;
        };
        let Some(table) = seq.layer_blocks.get(layer) else {
            return 0;
        };
        table
            .iter()
            .filter_map(|&idx| self.pool.get(idx).and_then(|b| b.as_ref()))
            .map(|b| b.len)
            .sum()
    }

    /// Total tokens evicted from `layer` for default sequence `0`.
    pub fn evicted_tokens(&self, layer: usize) -> usize {
        self.evicted_tokens_for(0, layer)
    }

    /// Total tokens evicted from `layer` for `seq_id`.
    pub fn evicted_tokens_for(&self, seq_id: usize, layer: usize) -> usize {
        self.sequences
            .get(seq_id)
            .filter(|s| s.active)
            .and_then(|s| s.evicted_tokens.get(layer))
            .copied()
            .unwrap_or(0)
    }

    /// Forks `src_seq` into a new sequence that shares all existing physical KV
    /// blocks via reference counting (zero-copy prefix sharing). Subsequent
    /// appends to a partially-filled shared block trigger copy-on-write.
    pub fn fork_sequence(&mut self, src_seq: usize) -> Result<usize, KvCacheError> {
        let src = self
            .sequences
            .get(src_seq)
            .filter(|s| s.active)
            .ok_or(KvCacheError::InvalidSequence)?
            .clone();

        for layer_table in &src.layer_blocks {
            for &phys_idx in layer_table {
                if let Some(block) = self.pool.get_mut(phys_idx).and_then(|b| b.as_mut()) {
                    block.ref_count += 1;
                }
            }
        }

        let new_id = self.sequences.len();
        self.sequences.push(src);
        Ok(new_id)
    }

    /// Releases a sequence, decrementing reference counts and freeing any
    /// physical blocks whose `ref_count` drops to zero.
    pub fn release_sequence(&mut self, seq_id: usize) -> Result<(), KvCacheError> {
        let seq = self
            .sequences
            .get_mut(seq_id)
            .filter(|s| s.active)
            .ok_or(KvCacheError::InvalidSequence)?;
        seq.active = false;
        let tables = core::mem::take(&mut seq.layer_blocks);
        for table in tables {
            for phys_idx in table {
                self.decref_block(phys_idx);
            }
        }
        Ok(())
    }

    /// Appends one token's K and V vectors to `layer` for default sequence `0`.
    pub fn append(&mut self, layer: usize, k: &[f32], v: &[f32]) -> Result<(), KvCacheError> {
        self.append_for_seq(0, layer, k, v)
    }

    /// Appends one token's K and V vectors to `layer` for `seq_id`.
    ///
    /// Handles copy-on-write if the tail block is shared, allocates a new block
    /// when full, and enforces both `window_size` and `max_memory_bytes` by
    /// evicting the oldest blocks when needed.
    pub fn append_for_seq(
        &mut self,
        seq_id: usize,
        layer: usize,
        k: &[f32],
        v: &[f32],
    ) -> Result<(), KvCacheError> {
        if layer >= self.n_layers {
            return Err(KvCacheError::InvalidLayer);
        }
        if !self.sequences.get(seq_id).map(|s| s.active).unwrap_or(false) {
            return Err(KvCacheError::InvalidSequence);
        }
        let expected = self.n_kv_heads * self.head_dim;
        if k.len() != expected || v.len() != expected {
            return Err(KvCacheError::DimensionMismatch);
        }

        // Determine if we need a new block or copy-on-write on the tail block.
        let tail_info = self.sequences[seq_id].layer_blocks[layer]
            .last()
            .copied()
            .and_then(|phys_idx| {
                self.pool[phys_idx]
                    .as_ref()
                    .map(|b| (phys_idx, b.is_full(), b.ref_count))
            });

        match tail_info {
            Some((phys_idx, false, 1)) => {
                // Fast path: unshared, non-full tail block.
                let block = self.pool[phys_idx].as_mut().unwrap();
                let pushed = block.push_token(k, v);
                debug_assert!(pushed);
            }
            Some((phys_idx, false, _ref_gt_1)) => {
                // Copy-on-write: clone shared tail block before mutating.
                self.ensure_capacity_for_new_block(seq_id, layer)?;
                let mut cloned = self.pool[phys_idx].as_ref().unwrap().clone();
                cloned.block_id = self.next_block_id;
                self.next_block_id += 1;
                cloned.ref_count = 1;
                let pushed = cloned.push_token(k, v);
                debug_assert!(pushed);

                let new_phys = self.insert_block(cloned);
                self.decref_block(phys_idx);
                if let Some(last) = self.sequences[seq_id].layer_blocks[layer].last_mut() {
                    *last = new_phys;
                }
            }
            _ => {
                // Either no blocks yet or tail block is full -> allocate a fresh block.
                self.ensure_capacity_for_new_block(seq_id, layer)?;
                let mut block = KvBlock::new(
                    self.next_block_id,
                    self.block_size,
                    self.n_kv_heads,
                    self.head_dim,
                    self.quant_mode,
                );
                self.next_block_id += 1;
                let pushed = block.push_token(k, v);
                debug_assert!(pushed);
                let phys_idx = self.insert_block(block);
                self.sequences[seq_id].layer_blocks[layer].push(phys_idx);
            }
        }

        // Enforce sliding-window eviction if configured.
        self.evict_sliding_window(seq_id, layer);

        Ok(())
    }

    /// Reads the physical block slice for `(seq_id, layer)`.
    pub fn layer_block_indices(&self, seq_id: usize, layer: usize) -> Option<&[usize]> {
        self.sequences
            .get(seq_id)
            .filter(|s| s.active)
            .and_then(|s| s.layer_blocks.get(layer))
            .map(|v| v.as_slice())
    }

    /// Returns a reference to a physical block by pool index.
    #[inline]
    pub fn block(&self, phys_idx: usize) -> Option<&KvBlock> {
        self.pool.get(phys_idx).and_then(|b| b.as_ref())
    }

    /// Reads the cached K and V vectors at logical `pos` (relative to the
    /// current non-evicted window) for `(seq_id, layer, kv_head)`.
    pub fn read_kv(
        &self,
        seq_id: usize,
        layer: usize,
        pos: usize,
        kv_head: usize,
        k_out: &mut [f32],
        v_out: &mut [f32],
    ) -> bool {
        let Some(indices) = self.layer_block_indices(seq_id, layer) else {
            return false;
        };
        let mut remaining = pos;
        for &phys_idx in indices {
            let Some(block) = self.block(phys_idx) else {
                return false;
            };
            if remaining < block.len {
                block.read_k(remaining, kv_head, k_out);
                block.read_v(remaining, kv_head, v_out);
                return true;
            }
            remaining -= block.len;
        }
        false
    }

    /// Clears all blocks across all layers for default sequence `0`.
    pub fn clear(&mut self) {
        let tables = core::mem::take(&mut self.sequences[0].layer_blocks);
        for table in tables {
            for phys_idx in table {
                self.decref_block(phys_idx);
            }
        }
        self.sequences[0].layer_blocks = (0..self.n_layers).map(|_| Vec::new()).collect();
        for e in &mut self.sequences[0].evicted_tokens {
            *e = 0;
        }
    }

    /// Evicts oldest blocks from `(seq_id, layer)` while removing the oldest
    /// block still leaves at least `window_size` tokens (or keeps total tokens
    /// bounded within `window_size + block_size - 1`, and strictly `<= window_size`
    /// whenever `window_size` is a multiple of `block_size`).
    fn evict_sliding_window(&mut self, seq_id: usize, layer: usize) {
        let Some(window) = self.window_size else {
            return;
        };
        loop {
            let total_tokens = self.seq_len_for(seq_id, layer);
            if total_tokens <= window {
                break;
            }
            let table = &self.sequences[seq_id].layer_blocks[layer];
            if table.len() <= 1 {
                break;
            }
            let oldest_idx = table[0];
            let oldest_len = self.pool[oldest_idx].as_ref().map(|b| b.len).unwrap_or(0);
            // Evict oldest block if we have strictly exceeded the window by at
            // least one full block (or if removing it still leaves >= window,
            // or if total_tokens > window and oldest block is full).
            if total_tokens - oldest_len >= window || total_tokens > window + self.block_size - 1 {
                self.sequences[seq_id].layer_blocks[layer].remove(0);
                self.sequences[seq_id].evicted_tokens[layer] += oldest_len;
                self.decref_block(oldest_idx);
            } else {
                break;
            }
        }
    }

    /// Ensures allocating one more physical block will not exceed `max_memory_bytes`,
    /// evicting oldest blocks from `(seq_id, layer)` (and if necessary other layers
    /// of `seq_id`) to make room.
    fn ensure_capacity_for_new_block(
        &mut self,
        seq_id: usize,
        layer: usize,
    ) -> Result<(), KvCacheError> {
        let block_bytes = self.block_byte_size();
        while self.memory_bytes() + block_bytes > self.max_memory_bytes {
            // Try evicting oldest block from this layer first.
            if self.evict_oldest_block(seq_id, layer) {
                continue;
            }
            // Otherwise evict oldest block from any layer of this sequence with > 1 block.
            let mut freed = false;
            for l in 0..self.n_layers {
                if self.sequences[seq_id].layer_blocks[l].len() > 1
                    && self.evict_oldest_block(seq_id, l)
                {
                    freed = true;
                    break;
                }
            }
            if !freed {
                return Err(KvCacheError::OutOfMemory);
            }
        }
        Ok(())
    }

    fn evict_oldest_block(&mut self, seq_id: usize, layer: usize) -> bool {
        if self.sequences[seq_id].layer_blocks[layer].is_empty() {
            return false;
        }
        let oldest_idx = self.sequences[seq_id].layer_blocks[layer].remove(0);
        let oldest_len = self.pool[oldest_idx].as_ref().map(|b| b.len).unwrap_or(0);
        self.sequences[seq_id].evicted_tokens[layer] += oldest_len;
        self.decref_block(oldest_idx);
        true
    }

    fn insert_block(&mut self, block: KvBlock) -> usize {
        self.live_blocks += 1;
        if let Some(slot) = self.free_list.pop() {
            self.pool[slot] = Some(block);
            slot
        } else {
            let idx = self.pool.len();
            self.pool.push(Some(block));
            idx
        }
    }

    fn decref_block(&mut self, phys_idx: usize) {
        if let Some(Some(block)) = self.pool.get_mut(phys_idx) {
            if block.ref_count > 1 {
                block.ref_count -= 1;
            } else {
                self.pool[phys_idx] = None;
                self.free_list.push(phys_idx);
                self.live_blocks -= 1;
            }
        }
    }
}

/// Numerically stable online-softmax Grouped-Query FlashAttention-lite.
///
/// Computes scaled dot-product attention in KV tiles of size `tile_size` using
/// running max (`m`) and running normalizer (`l`) rescaling so auxiliary memory
/// is `O(tile_size + head_dim)`, i.e. **O(1) in sequence length**.
///
/// # Tensor layouts (row-major flattened)
/// - `q`: `[q_len, n_heads, head_dim]`
/// - `k`: `[kv_len, n_kv_heads, head_dim]`
/// - `v`: `[kv_len, n_kv_heads, head_dim]`
/// - `out`: `[q_len, n_heads, head_dim]`
///
/// When `causal == true`, query index `qi` attends to key positions
/// `0..=(kv_len.saturating_sub(q_len) + qi)`, supporting both prefill
/// (`q_len == kv_len`) and incremental decode (`q_len < kv_len`).
#[allow(clippy::too_many_arguments)]
pub fn gqa_flash_attention(
    q: &[f32],
    k: &[f32],
    v: &[f32],
    q_len: usize,
    kv_len: usize,
    n_heads: usize,
    n_kv_heads: usize,
    head_dim: usize,
    tile_size: usize,
    causal: bool,
    out: &mut [f32],
) {
    assert!(n_heads > 0 && n_kv_heads > 0 && head_dim > 0);
    assert_eq!(n_heads % n_kv_heads, 0, "n_heads must be divisible by n_kv_heads");
    assert_eq!(q.len(), q_len * n_heads * head_dim);
    assert_eq!(k.len(), kv_len * n_kv_heads * head_dim);
    assert_eq!(v.len(), kv_len * n_kv_heads * head_dim);
    assert_eq!(out.len(), q_len * n_heads * head_dim);

    let tile = tile_size.max(1);
    let group_size = n_heads / n_kv_heads;
    let scale = 1.0 / sqrtf(head_dim as f32);
    let q_pos_offset = kv_len.saturating_sub(q_len);

    // O(tile_size + head_dim) scratch buffers — O(1) in kv_len.
    let mut tile_scores = vec![0.0f32; tile];
    let mut acc = vec![0.0f32; head_dim];

    for qi in 0..q_len {
        let max_k_pos = if causal {
            (q_pos_offset + qi).min(kv_len.saturating_sub(1))
        } else {
            kv_len.saturating_sub(1)
        };

        for h in 0..n_heads {
            let kv_h = h / group_size;
            let q_off = (qi * n_heads + h) * head_dim;
            let q_head = &q[q_off..q_off + head_dim];

            let mut m = f32::NEG_INFINITY;
            let mut l = 0.0f32;
            for a in acc.iter_mut() {
                *a = 0.0;
            }

            if kv_len > 0 {
                let active_kv = if causal {
                    (max_k_pos + 1).min(kv_len)
                } else {
                    kv_len
                };

                let mut tile_start = 0;
                while tile_start < active_kv {
                    let tile_end = (tile_start + tile).min(active_kv);
                    let count = tile_end - tile_start;

                    // Pass 1 over tile: compute scaled Q*K^T and find tile max.
                    let mut tile_max = f32::NEG_INFINITY;
                    for ti in 0..count {
                        let ki = tile_start + ti;
                        let k_off = (ki * n_kv_heads + kv_h) * head_dim;
                        let k_head = &k[k_off..k_off + head_dim];
                        let mut dot = 0.0f32;
                        for d in 0..head_dim {
                            dot += q_head[d] * k_head[d];
                        }
                        let s = dot * scale;
                        tile_scores[ti] = s;
                        if s > tile_max {
                            tile_max = s;
                        }
                    }

                    // Online softmax rescaling.
                    let m_new = if m > tile_max { m } else { tile_max };
                    let alpha = if m == f32::NEG_INFINITY {
                        0.0
                    } else {
                        expf(m - m_new)
                    };

                    if alpha != 1.0 {
                        for a in acc.iter_mut() {
                            *a *= alpha;
                        }
                        l *= alpha;
                    }

                    // Pass 2 over tile: accumulate exp(s - m_new) * V.
                    for ti in 0..count {
                        let ki = tile_start + ti;
                        let p = expf(tile_scores[ti] - m_new);
                        l += p;
                        let v_off = (ki * n_kv_heads + kv_h) * head_dim;
                        let v_head = &v[v_off..v_off + head_dim];
                        for d in 0..head_dim {
                            acc[d] += p * v_head[d];
                        }
                    }

                    m = m_new;
                    tile_start = tile_end;
                }
            }

            let out_slice = &mut out[q_off..q_off + head_dim];
            if l > 0.0 {
                let inv_l = 1.0 / l;
                for d in 0..head_dim {
                    out_slice[d] = acc[d] * inv_l;
                }
            } else {
                for d in 0..head_dim {
                    out_slice[d] = 0.0;
                }
            }
        }
    }
}

/// Single-token online-softmax Grouped-Query FlashAttention-lite directly over
/// the physical blocks of a [`PagedKvCache`] (zero KV-copy, O(1) memory in
/// sequence length).
///
/// - `q`: `[n_heads * head_dim]`
/// - `out`: `[n_heads * head_dim]`
pub fn gqa_flash_attention_paged(
    q: &[f32],
    cache: &PagedKvCache,
    seq_id: usize,
    layer: usize,
    n_heads: usize,
    out: &mut [f32],
) {
    let n_kv_heads = cache.n_kv_heads();
    let head_dim = cache.head_dim();
    let block_size = cache.block_size();
    assert!(n_heads > 0 && n_heads % n_kv_heads == 0);
    assert_eq!(q.len(), n_heads * head_dim);
    assert_eq!(out.len(), n_heads * head_dim);

    let group_size = n_heads / n_kv_heads;
    let scale = 1.0 / sqrtf(head_dim as f32);

    let Some(block_indices) = cache.layer_block_indices(seq_id, layer) else {
        for o in out.iter_mut() {
            *o = 0.0;
        }
        return;
    };

    let mut tile_scores = vec![0.0f32; block_size];
    let mut acc = vec![0.0f32; head_dim];

    for h in 0..n_heads {
        let kv_h = h / group_size;
        let q_off = h * head_dim;
        let q_head = &q[q_off..q_off + head_dim];

        let mut m = f32::NEG_INFINITY;
        let mut l = 0.0f32;
        for a in acc.iter_mut() {
            *a = 0.0;
        }

        // Each physical KvBlock naturally acts as a FlashAttention tile!
        for &phys_idx in block_indices {
            let Some(block) = cache.block(phys_idx) else {
                continue;
            };
            if block.len == 0 {
                continue;
            }

            let mut tile_max = f32::NEG_INFINITY;
            for slot in 0..block.len {
                let s = block.dot_k(slot, kv_h, q_head) * scale;
                tile_scores[slot] = s;
                if s > tile_max {
                    tile_max = s;
                }
            }

            let m_new = if m > tile_max { m } else { tile_max };
            let alpha = if m == f32::NEG_INFINITY {
                0.0
            } else {
                expf(m - m_new)
            };
            if alpha != 1.0 {
                for a in acc.iter_mut() {
                    *a *= alpha;
                }
                l *= alpha;
            }

            for slot in 0..block.len {
                let p = expf(tile_scores[slot] - m_new);
                l += p;
                block.accum_v(slot, kv_h, p, &mut acc);
            }

            m = m_new;
        }

        let out_slice = &mut out[q_off..q_off + head_dim];
        if l > 0.0 {
            let inv_l = 1.0 / l;
            for d in 0..head_dim {
                out_slice[d] = acc[d] * inv_l;
            }
        } else {
            for d in 0..head_dim {
                out_slice[d] = 0.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Naive O(N^2) materialized attention reference for numerical parity tests.
    #[allow(clippy::too_many_arguments)]
    fn naive_gqa_attention(
        q: &[f32],
        k: &[f32],
        v: &[f32],
        q_len: usize,
        kv_len: usize,
        n_heads: usize,
        n_kv_heads: usize,
        head_dim: usize,
        causal: bool,
    ) -> Vec<f32> {
        let group_size = n_heads / n_kv_heads;
        let scale = 1.0 / sqrtf(head_dim as f32);
        let q_pos_offset = kv_len.saturating_sub(q_len);
        let mut out = vec![0.0f32; q_len * n_heads * head_dim];

        for qi in 0..q_len {
            let max_k = if causal {
                (q_pos_offset + qi + 1).min(kv_len)
            } else {
                kv_len
            };
            for h in 0..n_heads {
                let kv_h = h / group_size;
                let q_off = (qi * n_heads + h) * head_dim;
                let mut scores = vec![0.0f32; max_k];
                let mut max_s = f32::NEG_INFINITY;
                for ki in 0..max_k {
                    let k_off = (ki * n_kv_heads + kv_h) * head_dim;
                    let mut dot = 0.0f32;
                    for d in 0..head_dim {
                        dot += q[q_off + d] * k[k_off + d];
                    }
                    let s = dot * scale;
                    scores[ki] = s;
                    if s > max_s {
                        max_s = s;
                    }
                }
                let mut sum_exp = 0.0f32;
                let mut probs = vec![0.0f32; max_k];
                for ki in 0..max_k {
                    let p = expf(scores[ki] - max_s);
                    probs[ki] = p;
                    sum_exp += p;
                }
                for ki in 0..max_k {
                    let w = probs[ki] / sum_exp;
                    let v_off = (ki * n_kv_heads + kv_h) * head_dim;
                    for d in 0..head_dim {
                        out[q_off + d] += w * v[v_off + d];
                    }
                }
            }
        }
        out
    }

    fn det_vec(len: usize, seed: u64) -> Vec<f32> {
        let mut s = seed;
        (0..len)
            .map(|_| {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let u = ((s >> 32) as u32) as f32 / (u32::MAX as f32);
                u * 2.0 - 1.0
            })
            .collect()
    }

    #[test]
    fn flash_attention_matches_naive_causal_and_gqa() {
        let q_len = 19;
        let kv_len = 19;
        let n_heads = 6;
        let n_kv_heads = 2;
        let head_dim = 16;

        let q = det_vec(q_len * n_heads * head_dim, 101);
        let k = det_vec(kv_len * n_kv_heads * head_dim, 202);
        let v = det_vec(kv_len * n_kv_heads * head_dim, 303);

        let expected = naive_gqa_attention(&q, &k, &v, q_len, kv_len, n_heads, n_kv_heads, head_dim, true);

        for &tile_size in &[1usize, 3, 4, 8, 32] {
            let mut actual = vec![0.0f32; expected.len()];
            gqa_flash_attention(
                &q,
                &k,
                &v,
                q_len,
                kv_len,
                n_heads,
                n_kv_heads,
                head_dim,
                tile_size,
                true,
                &mut actual,
            );
            let max_err = expected
                .iter()
                .zip(actual.iter())
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(
                max_err < 1e-5,
                "tile_size={tile_size} max_err={max_err} >= 1e-5"
            );
        }
    }

    #[test]
    fn flash_attention_matches_naive_extreme_logits_stability() {
        // Stress online-softmax numerical stability with large magnitude Q/K values.
        let q_len = 5;
        let kv_len = 25;
        let n_heads = 4;
        let n_kv_heads = 2;
        let head_dim = 8;

        let q: Vec<f32> = det_vec(q_len * n_heads * head_dim, 11)
            .into_iter()
            .map(|x| x * 12.0)
            .collect();
        let k: Vec<f32> = det_vec(kv_len * n_kv_heads * head_dim, 22)
            .into_iter()
            .map(|x| x * 12.0)
            .collect();
        let v = det_vec(kv_len * n_kv_heads * head_dim, 33);

        let expected = naive_gqa_attention(&q, &k, &v, q_len, kv_len, n_heads, n_kv_heads, head_dim, false);
        let mut actual = vec![0.0f32; expected.len()];
        gqa_flash_attention(&q, &k, &v, q_len, kv_len, n_heads, n_kv_heads, head_dim, 4, false, &mut actual);

        for (i, (&e, &a)) in expected.iter().zip(actual.iter()).enumerate() {
            assert!(a.is_finite(), "non-finite output at {i}");
            assert!((e - a).abs() < 1e-5, "idx={i} expected={e} actual={a}");
        }
    }

    #[test]
    fn paged_flash_attention_matches_contiguous_f32_and_int8() {
        let kv_len = 17;
        let n_heads = 4;
        let n_kv_heads = 2;
        let head_dim = 8;
        let stride = n_kv_heads * head_dim;

        let q = det_vec(n_heads * head_dim, 77);
        let k = det_vec(kv_len * stride, 88);
        let v = det_vec(kv_len * stride, 99);

        let expected = naive_gqa_attention(&q, &k, &v, 1, kv_len, n_heads, n_kv_heads, head_dim, true);

        // F32 paged cache
        let mut cache_f32 = PagedKvCache::new(1, n_kv_heads, head_dim, 4, KvQuantMode::F32, 65536, None).unwrap();
        for t in 0..kv_len {
            cache_f32
                .append(0, &k[t * stride..(t + 1) * stride], &v[t * stride..(t + 1) * stride])
                .unwrap();
        }
        let mut out_f32 = vec![0.0f32; n_heads * head_dim];
        gqa_flash_attention_paged(&q, &cache_f32, 0, 0, n_heads, &mut out_f32);
        let max_err_f32 = expected
            .iter()
            .zip(out_f32.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(max_err_f32 < 1e-5, "F32 paged parity err={max_err_f32}");

        // Int8 paged cache (should be close, within quantization noise, and strictly smaller)
        let mut cache_i8 = PagedKvCache::new(1, n_kv_heads, head_dim, 4, KvQuantMode::Int8, 65536, None).unwrap();
        for t in 0..kv_len {
            cache_i8
                .append(0, &k[t * stride..(t + 1) * stride], &v[t * stride..(t + 1) * stride])
                .unwrap();
        }
        assert!(cache_i8.memory_bytes() < cache_f32.memory_bytes());
        let mut out_i8 = vec![0.0f32; n_heads * head_dim];
        gqa_flash_attention_paged(&q, &cache_i8, 0, 0, n_heads, &mut out_i8);
        let max_err_i8 = expected
            .iter()
            .zip(out_i8.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(max_err_i8 < 5e-2, "Int8 paged err={max_err_i8} too large");
    }

    #[test]
    fn paged_kv_cache_sliding_window_and_memory_cap_eviction() {
        let n_kv_heads = 2;
        let head_dim = 4;
        let block_size = 4;
        let stride = n_kv_heads * head_dim;
        // Each F32 block = 4 * 2 * 4 * 4 * 2 = 256 bytes.
        // Budget = 768 bytes (max 3 blocks), window = 8 tokens (2 blocks).
        let mut cache = PagedKvCache::new(
            1,
            n_kv_heads,
            head_dim,
            block_size,
            KvQuantMode::F32,
            768,
            Some(8),
        )
        .unwrap();

        for t in 0..20 {
            let k = vec![t as f32; stride];
            let v = vec![(t * 10) as f32; stride];
            cache.append(0, &k, &v).unwrap();
            assert!(
                cache.memory_bytes() <= cache.max_memory_bytes(),
                "memory cap violated at t={t}: {} > {}",
                cache.memory_bytes(),
                cache.max_memory_bytes()
            );
        }

        // After 20 tokens with block_size=4 and window=8, oldest 3 blocks (12 tokens)
        // must have been evicted, leaving tokens 12..20 (8 tokens).
        assert_eq!(cache.seq_len(0), 8);
        assert_eq!(cache.evicted_tokens(0), 12);
        assert_eq!(cache.live_block_count(), 2);

        let mut k_read = vec![0.0f32; head_dim];
        let mut v_read = vec![0.0f32; head_dim];
        assert!(cache.read_kv(0, 0, 0, 0, &mut k_read, &mut v_read));
        assert_eq!(k_read[0], 12.0);
        assert_eq!(v_read[0], 120.0);

        assert!(cache.read_kv(0, 0, 7, 0, &mut k_read, &mut v_read));
        assert_eq!(k_read[0], 19.0);
        assert_eq!(v_read[0], 190.0);
    }

    #[test]
    fn paged_kv_cache_prefix_sharing_and_copy_on_write() {
        let n_kv_heads = 1;
        let head_dim = 4;
        let block_size = 4;
        let mut cache = PagedKvCache::new(1, n_kv_heads, head_dim, block_size, KvQuantMode::F32, 8192, None).unwrap();

        // Populate 6 tokens (1 full block + 1 half-full block).
        for t in 0..6 {
            let k = vec![t as f32; 4];
            let v = vec![(t + 100) as f32; 4];
            cache.append(0, &k, &v).unwrap();
        }
        assert_eq!(cache.live_block_count(), 2);
        assert_eq!(cache.shared_block_count(), 0);

        // Fork sequence 0 -> sequence 1 (zero-copy sharing of both blocks).
        let seq1 = cache.fork_sequence(0).unwrap();
        assert_eq!(cache.live_block_count(), 2);
        assert_eq!(cache.shared_block_count(), 2);

        // Append divergent token to seq1 -> triggers copy-on-write on tail block only.
        cache.append_for_seq(seq1, 0, &[99.0; 4], &[999.0; 4]).unwrap();
        assert_eq!(cache.live_block_count(), 3);
        assert_eq!(cache.shared_block_count(), 1); // First full prefix block remains shared!
        assert_eq!(cache.seq_len_for(0, 0), 6);
        assert_eq!(cache.seq_len_for(seq1, 0), 7);

        // Verify seq0 was untouched and seq1 has new token at pos 6.
        let mut k_out = [0.0f32; 4];
        let mut v_out = [0.0f32; 4];
        assert!(cache.read_kv(seq1, 0, 6, 0, &mut k_out, &mut v_out));
        assert_eq!(k_out[0], 99.0);
        assert!(!cache.read_kv(0, 0, 6, 0, &mut k_out, &mut v_out));

        // Release seq1 -> frees its private block, unshares prefix block.
        cache.release_sequence(seq1).unwrap();
        assert_eq!(cache.live_block_count(), 2);
        assert_eq!(cache.shared_block_count(), 0);
    }
}
