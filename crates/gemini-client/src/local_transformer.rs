//! Pure-Rust `#![no_std]` + `alloc` Decoder-Only Transformer forward pass
//! (`RMSNorm`, `RoPE`, `SwiGLU`, GQA FlashAttention over `PagedKvCache`) and
//! deterministic `TokenSampler` (`Greedy`, `Temperature`, `TopK`, `TopP`,
//! `RepetitionPenalty`, PCG32 RNG).

use alloc::vec;
use alloc::vec::Vec;
use libm::{cosf, expf, powf, sinf, sqrtf};

use crate::kv_cache_flash::{
    gqa_flash_attention_paged, KvCacheError, KvQuantMode, PagedKvCache,
};

/// Errors returned by [`LocalTransformer`] construction or inference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformerError {
    /// Invalid hyperparameter configuration.
    InvalidConfig,
    /// Weight tensor length does not match `TransformerConfig`.
    WeightShapeMismatch,
    /// Input `token_id >= vocab_size`.
    TokenOutOfRange,
    /// Sequence position `pos >= max_seq_len`.
    PositionOutOfRange,
    /// Underlying KV-cache error.
    KvCache(KvCacheError),
}

impl From<KvCacheError> for TransformerError {
    fn from(e: KvCacheError) -> Self {
        Self::KvCache(e)
    }
}

/// Configuration for a decoder-only [`LocalTransformer`].
#[derive(Debug, Clone, PartialEq)]
pub struct TransformerConfig {
    pub vocab_size: usize,
    pub hidden_size: usize,
    pub intermediate_size: usize,
    pub n_layers: usize,
    pub n_heads: usize,
    pub n_kv_heads: usize,
    pub head_dim: usize,
    pub rms_norm_eps: f32,
    pub rope_theta: f32,
    pub max_seq_len: usize,
    pub kv_block_size: usize,
    pub kv_quant_mode: KvQuantMode,
    pub kv_window_size: Option<usize>,
    pub kv_max_memory_bytes: usize,
}

impl TransformerConfig {
    /// Validates structural invariants of the configuration.
    pub fn validate(&self) -> Result<(), TransformerError> {
        if self.vocab_size == 0
            || self.hidden_size == 0
            || self.intermediate_size == 0
            || self.n_layers == 0
            || self.n_heads == 0
            || self.n_kv_heads == 0
            || self.head_dim == 0
            || self.max_seq_len == 0
            || self.kv_block_size == 0
        {
            return Err(TransformerError::InvalidConfig);
        }
        if self.n_heads % self.n_kv_heads != 0 {
            return Err(TransformerError::InvalidConfig);
        }
        if self.head_dim % 2 != 0 {
            return Err(TransformerError::InvalidConfig);
        }
        if self.n_heads * self.head_dim != self.hidden_size {
            return Err(TransformerError::InvalidConfig);
        }
        if !(self.rms_norm_eps > 0.0 && self.rms_norm_eps.is_finite()) {
            return Err(TransformerError::InvalidConfig);
        }
        if !(self.rope_theta > 0.0 && self.rope_theta.is_finite()) {
            return Err(TransformerError::InvalidConfig);
        }
        Ok(())
    }
}

/// Root-Mean-Square Layer Normalization:
/// `out[i] = x[i] / sqrt(mean(x^2) + eps) * weight[i]`.
pub fn rms_norm(x: &[f32], weight: &[f32], eps: f32, out: &mut [f32]) {
    let n = x.len();
    assert_eq!(weight.len(), n);
    assert_eq!(out.len(), n);
    if n == 0 {
        return;
    }

    let mut sum_sq = 0.0f32;
    for &v in x {
        sum_sq += v * v;
    }
    let inv_rms = 1.0 / sqrtf(sum_sq / (n as f32) + eps);
    for i in 0..n {
        out[i] = x[i] * inv_rms * weight[i];
    }
}

/// Applies Rotary Positional Embeddings (RoPE) in-place to `vec` of shape
/// `[n_heads, head_dim]` at token position `pos`.
///
/// Uses the standard half-split pairing `(i, i + head_dim / 2)` for
/// `i in 0..head_dim/2`, which is an orthogonal rotation and preserves each
/// head's Euclidean L2 norm.
pub fn apply_rope(
    vec: &mut [f32],
    n_heads: usize,
    head_dim: usize,
    pos: usize,
    rope_theta: f32,
) {
    assert_eq!(head_dim % 2, 0, "RoPE requires even head_dim");
    assert_eq!(vec.len(), n_heads * head_dim);

    let half = head_dim / 2;
    let pos_f = pos as f32;

    for i in 0..half {
        let exponent = (2 * i) as f32 / (head_dim as f32);
        let freq = 1.0 / powf(rope_theta, exponent);
        let angle = pos_f * freq;
        let sin_a = sinf(angle);
        let cos_a = cosf(angle);

        for h in 0..n_heads {
            let base = h * head_dim;
            let x0 = vec[base + i];
            let x1 = vec[base + i + half];
            vec[base + i] = x0 * cos_a - x1 * sin_a;
            vec[base + i + half] = x0 * sin_a + x1 * cos_a;
        }
    }
}

/// SiLU / Swish activation: `x / (1 + exp(-x))`.
#[inline]
pub fn silu(x: f32) -> f32 {
    x / (1.0 + expf(-x))
}

/// Matrix-vector product `y = W * x` where `W` is row-major `[rows, cols]`.
#[inline]
fn matvec(w: &[f32], x: &[f32], rows: usize, cols: usize, y: &mut [f32]) {
    debug_assert_eq!(w.len(), rows * cols);
    debug_assert_eq!(x.len(), cols);
    debug_assert_eq!(y.len(), rows);

    for r in 0..rows {
        let row = &w[r * cols..(r + 1) * cols];
        let mut sum = 0.0f32;
        for c in 0..cols {
            sum += row[c] * x[c];
        }
        y[r] = sum;
    }
}

/// SwiGLU Feed-Forward Network:
/// `out = W_down * (SiLU(W_gate * x) ⊙ (W_up * x))`.
///
/// - `x`: `[hidden_size]`
/// - `w_gate`: `[intermediate_size, hidden_size]`
/// - `w_up`: `[intermediate_size, hidden_size]`
/// - `w_down`: `[hidden_size, intermediate_size]`
/// - `out`: `[hidden_size]`
pub fn swiglu_ffn(
    x: &[f32],
    w_gate: &[f32],
    w_up: &[f32],
    w_down: &[f32],
    hidden_size: usize,
    intermediate_size: usize,
    out: &mut [f32],
) {
    assert_eq!(x.len(), hidden_size);
    assert_eq!(w_gate.len(), intermediate_size * hidden_size);
    assert_eq!(w_up.len(), intermediate_size * hidden_size);
    assert_eq!(w_down.len(), hidden_size * intermediate_size);
    assert_eq!(out.len(), hidden_size);

    let mut hidden = vec![0.0f32; intermediate_size];
    for r in 0..intermediate_size {
        let off = r * hidden_size;
        let g_row = &w_gate[off..off + hidden_size];
        let u_row = &w_up[off..off + hidden_size];
        let mut g_sum = 0.0f32;
        let mut u_sum = 0.0f32;
        for c in 0..hidden_size {
            let xc = x[c];
            g_sum += g_row[c] * xc;
            u_sum += u_row[c] * xc;
        }
        hidden[r] = silu(g_sum) * u_sum;
    }

    matvec(w_down, &hidden, hidden_size, intermediate_size, out);
}

/// Weights for a single decoder-only transformer block.
#[derive(Debug, Clone)]
pub struct TransformerLayerWeights {
    pub attn_norm: Vec<f32>,
    pub wq: Vec<f32>,
    pub wk: Vec<f32>,
    pub wv: Vec<f32>,
    pub wo: Vec<f32>,
    pub ffn_norm: Vec<f32>,
    pub w_gate: Vec<f32>,
    pub w_up: Vec<f32>,
    pub w_down: Vec<f32>,
}

impl TransformerLayerWeights {
    fn validate(&self, cfg: &TransformerConfig) -> Result<(), TransformerError> {
        let h = cfg.hidden_size;
        let kv_dim = cfg.n_kv_heads * cfg.head_dim;
        let inter = cfg.intermediate_size;
        if self.attn_norm.len() != h
            || self.wq.len() != h * h
            || self.wk.len() != kv_dim * h
            || self.wv.len() != kv_dim * h
            || self.wo.len() != h * h
            || self.ffn_norm.len() != h
            || self.w_gate.len() != inter * h
            || self.w_up.len() != inter * h
            || self.w_down.len() != h * inter
        {
            return Err(TransformerError::WeightShapeMismatch);
        }
        Ok(())
    }
}

/// Pure-Rust Decoder-Only Transformer with RMSNorm, RoPE, SwiGLU FFN, and
/// paged GQA FlashAttention-lite.
#[derive(Debug, Clone)]
pub struct LocalTransformer {
    pub config: TransformerConfig,
    pub token_embeddings: Vec<f32>,
    pub layers: Vec<TransformerLayerWeights>,
    pub final_norm: Vec<f32>,
    pub lm_head: Vec<f32>,
}

impl LocalTransformer {
    /// Constructs a `LocalTransformer` from explicit weights, validating all shapes.
    pub fn new(
        config: TransformerConfig,
        token_embeddings: Vec<f32>,
        layers: Vec<TransformerLayerWeights>,
        final_norm: Vec<f32>,
        lm_head: Vec<f32>,
    ) -> Result<Self, TransformerError> {
        config.validate()?;
        if token_embeddings.len() != config.vocab_size * config.hidden_size
            || layers.len() != config.n_layers
            || final_norm.len() != config.hidden_size
            || lm_head.len() != config.vocab_size * config.hidden_size
        {
            return Err(TransformerError::WeightShapeMismatch);
        }
        for layer in &layers {
            layer.validate(&config)?;
        }
        Ok(Self {
            config,
            token_embeddings,
            layers,
            final_norm,
            lm_head,
        })
    }

    /// Constructs a `LocalTransformer` with deterministic Xavier-scaled weights
    /// generated via [`Pcg32`] (useful for unit tests and benchmarking).
    pub fn new_deterministic(
        config: TransformerConfig,
        seed: u64,
    ) -> Result<Self, TransformerError> {
        config.validate()?;
        let mut rng = Pcg32::new(seed, 0xda3e39cb94b95bdb);
        let mut init_mat = |rows: usize, cols: usize| -> Vec<f32> {
            let scale = 1.0 / sqrtf(cols as f32);
            (0..rows * cols)
                .map(|_| (rng.next_f32() * 2.0 - 1.0) * scale)
                .collect()
        };

        let h = config.hidden_size;
        let kv_dim = config.n_kv_heads * config.head_dim;
        let inter = config.intermediate_size;

        let token_embeddings = init_mat(config.vocab_size, h);
        let mut layers = Vec::with_capacity(config.n_layers);
        for _ in 0..config.n_layers {
            layers.push(TransformerLayerWeights {
                attn_norm: vec![1.0; h],
                wq: init_mat(h, h),
                wk: init_mat(kv_dim, h),
                wv: init_mat(kv_dim, h),
                wo: init_mat(h, h),
                ffn_norm: vec![1.0; h],
                w_gate: init_mat(inter, h),
                w_up: init_mat(inter, h),
                w_down: init_mat(h, inter),
            });
        }
        let final_norm = vec![1.0; h];
        let lm_head = init_mat(config.vocab_size, h);

        Self::new(config, token_embeddings, layers, final_norm, lm_head)
    }

    /// Allocates a [`PagedKvCache`] configured to match this transformer.
    pub fn create_kv_cache(&self) -> Result<PagedKvCache, KvCacheError> {
        PagedKvCache::new(
            self.config.n_layers,
            self.config.n_kv_heads,
            self.config.head_dim,
            self.config.kv_block_size,
            self.config.kv_quant_mode,
            self.config.kv_max_memory_bytes,
            self.config.kv_window_size,
        )
    }

    /// Runs a single-token autoregressive forward step at sequence position `pos`,
    /// updating `kv_cache` (for sequence `0`) and returning unnormalized logits
    /// of length `vocab_size`.
    pub fn forward_step(
        &self,
        token_id: usize,
        pos: usize,
        kv_cache: &mut PagedKvCache,
    ) -> Result<Vec<f32>, TransformerError> {
        self.forward_step_for_seq(0, token_id, pos, kv_cache)
    }

    /// Runs a single-token autoregressive forward step for `seq_id`.
    pub fn forward_step_for_seq(
        &self,
        seq_id: usize,
        token_id: usize,
        pos: usize,
        kv_cache: &mut PagedKvCache,
    ) -> Result<Vec<f32>, TransformerError> {
        let cfg = &self.config;
        if token_id >= cfg.vocab_size {
            return Err(TransformerError::TokenOutOfRange);
        }
        if pos >= cfg.max_seq_len {
            return Err(TransformerError::PositionOutOfRange);
        }

        let h = cfg.hidden_size;
        let kv_dim = cfg.n_kv_heads * cfg.head_dim;

        // 1. Token embedding lookup.
        let emb_off = token_id * h;
        let mut x = self.token_embeddings[emb_off..emb_off + h].to_vec();

        // Reusable step scratch buffers.
        let mut x_norm = vec![0.0f32; h];
        let mut q = vec![0.0f32; h];
        let mut k = vec![0.0f32; kv_dim];
        let mut v = vec![0.0f32; kv_dim];
        let mut attn_out = vec![0.0f32; h];
        let mut proj_out = vec![0.0f32; h];
        let mut ffn_out = vec![0.0f32; h];

        // 2. Decoder layers.
        for (layer_idx, layer) in self.layers.iter().enumerate() {
            // Pre-attention RMSNorm.
            rms_norm(&x, &layer.attn_norm, cfg.rms_norm_eps, &mut x_norm);

            // Q, K, V projections.
            matvec(&layer.wq, &x_norm, h, h, &mut q);
            matvec(&layer.wk, &x_norm, kv_dim, h, &mut k);
            matvec(&layer.wv, &x_norm, kv_dim, h, &mut v);

            // Rotary positional embeddings on Q and K.
            apply_rope(&mut q, cfg.n_heads, cfg.head_dim, pos, cfg.rope_theta);
            apply_rope(&mut k, cfg.n_kv_heads, cfg.head_dim, pos, cfg.rope_theta);

            // Append K, V into paged KV cache.
            kv_cache.append_for_seq(seq_id, layer_idx, &k, &v)?;

            // Paged GQA FlashAttention-lite.
            gqa_flash_attention_paged(&q, kv_cache, seq_id, layer_idx, cfg.n_heads, &mut attn_out);

            // Output projection + residual connection.
            matvec(&layer.wo, &attn_out, h, h, &mut proj_out);
            for i in 0..h {
                x[i] += proj_out[i];
            }

            // Pre-FFN RMSNorm + SwiGLU FFN + residual connection.
            rms_norm(&x, &layer.ffn_norm, cfg.rms_norm_eps, &mut x_norm);
            swiglu_ffn(
                &x_norm,
                &layer.w_gate,
                &layer.w_up,
                &layer.w_down,
                h,
                cfg.intermediate_size,
                &mut ffn_out,
            );
            for i in 0..h {
                x[i] += ffn_out[i];
            }
        }

        // 3. Final RMSNorm + LM head logits.
        rms_norm(&x, &self.final_norm, cfg.rms_norm_eps, &mut x_norm);
        let mut logits = vec![0.0f32; cfg.vocab_size];
        matvec(&self.lm_head, &x_norm, cfg.vocab_size, h, &mut logits);
        Ok(logits)
    }

    /// Prefills `prompt_tokens` and autoregressively generates `max_new_tokens`
    /// using `sampler`, returning the generated continuation tokens.
    pub fn generate(
        &self,
        prompt_tokens: &[usize],
        max_new_tokens: usize,
        sampler: &mut TokenSampler,
    ) -> Result<Vec<usize>, TransformerError> {
        if prompt_tokens.is_empty() || max_new_tokens == 0 {
            return Ok(Vec::new());
        }

        let mut kv_cache = self.create_kv_cache()?;
        let mut history = prompt_tokens.to_vec();
        let mut last_logits = Vec::new();

        for (pos, &tok) in prompt_tokens.iter().enumerate() {
            last_logits = self.forward_step(tok, pos, &mut kv_cache)?;
        }

        let mut generated = Vec::with_capacity(max_new_tokens);
        for step in 0..max_new_tokens {
            let next_tok = sampler.sample(&last_logits, &history);
            generated.push(next_tok);
            history.push(next_tok);

            let next_pos = prompt_tokens.len() + step;
            if step + 1 < max_new_tokens && next_pos < self.config.max_seq_len {
                last_logits = self.forward_step(next_tok, next_pos, &mut kv_cache)?;
            } else {
                break;
            }
        }

        Ok(generated)
    }
}

/// Deterministic PCG32 (PCG-XSH-RR) pseudo-random number generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pcg32 {
    state: u64,
    inc: u64,
}

impl Pcg32 {
    /// Creates a seeded PCG32 generator with stream selector `stream`.
    pub fn new(seed: u64, stream: u64) -> Self {
        let mut rng = Self {
            state: 0,
            inc: (stream << 1) | 1,
        };
        let _ = rng.next_u32();
        rng.state = rng.state.wrapping_add(seed);
        let _ = rng.next_u32();
        rng
    }

    /// Generates the next uniform `u32`.
    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        let oldstate = self.state;
        self.state = oldstate
            .wrapping_mul(6364136223846793005)
            .wrapping_add(self.inc);
        let xorshifted = (((oldstate >> 18) ^ oldstate) >> 27) as u32;
        let rot = (oldstate >> 59) as u32;
        xorshifted.rotate_right(rot)
    }

    /// Generates a uniform `f32` in `[0.0, 1.0)`.
    #[inline]
    pub fn next_f32(&mut self) -> f32 {
        // Use top 24 bits for exact IEEE-754 f32 mantissa precision.
        let bits = self.next_u32() >> 8;
        (bits as f32) * (1.0 / 16_777_216.0)
    }
}

/// Repetition penalty applied to recently seen tokens in history.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RepetitionPenalty {
    /// Penalty factor `> 1.0` discourages repetition (`1.0` = disabled).
    pub penalty: f32,
    /// Number of most recent history tokens to inspect (`0` = all history).
    pub window: usize,
}

/// Token selection strategy for [`TokenSampler`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SamplerStrategy {
    /// Deterministic argmax (tie-broken by lowest token ID).
    Greedy,
    /// Softmax sampling with temperature scaling.
    Temperature(f32),
    /// Truncate to top-`k` logits, then sample with temperature.
    TopK { k: usize, temperature: f32 },
    /// Nucleus sampling: smallest prefix with cumulative probability `>= p`.
    TopP { p: f32, temperature: f32 },
    /// Combined temperature + optional Top-K + optional Top-P.
    Combined {
        temperature: f32,
        top_k: Option<usize>,
        top_p: Option<f32>,
    },
}

/// Deterministic token sampler supporting `Greedy`, `Temperature`, `TopK`,
/// `TopP` (nucleus), `RepetitionPenalty`, and [`Pcg32`] RNG.
#[derive(Debug, Clone)]
pub struct TokenSampler {
    pub strategy: SamplerStrategy,
    pub repetition_penalty: Option<RepetitionPenalty>,
    pub rng: Pcg32,
}

impl TokenSampler {
    /// Creates a greedy (argmax) sampler.
    pub fn greedy() -> Self {
        Self {
            strategy: SamplerStrategy::Greedy,
            repetition_penalty: None,
            rng: Pcg32::new(0, 1),
        }
    }

    /// Creates a temperature sampler with deterministic PCG32 seed.
    pub fn temperature(temp: f32, seed: u64) -> Self {
        Self {
            strategy: SamplerStrategy::Temperature(temp),
            repetition_penalty: None,
            rng: Pcg32::new(seed, 1),
        }
    }

    /// Creates a Top-K sampler with deterministic PCG32 seed.
    pub fn top_k(k: usize, temperature: f32, seed: u64) -> Self {
        Self {
            strategy: SamplerStrategy::TopK { k, temperature },
            repetition_penalty: None,
            rng: Pcg32::new(seed, 1),
        }
    }

    /// Creates a Top-P (nucleus) sampler with deterministic PCG32 seed.
    pub fn top_p(p: f32, temperature: f32, seed: u64) -> Self {
        Self {
            strategy: SamplerStrategy::TopP { p, temperature },
            repetition_penalty: None,
            rng: Pcg32::new(seed, 1),
        }
    }

    /// Attaches a [`RepetitionPenalty`] to this sampler.
    pub fn with_repetition_penalty(mut self, penalty: f32, window: usize) -> Self {
        self.repetition_penalty = Some(RepetitionPenalty { penalty, window });
        self
    }

    /// Samples a token ID from `logits` given recent `history`.
    pub fn sample(&mut self, logits: &[f32], history: &[usize]) -> usize {
        assert!(!logits.is_empty(), "logits must be non-empty");

        let mut adjusted = logits.to_vec();

        // 1. Apply repetition penalty (CTRL / HuggingFace convention).
        if let Some(rp) = self.repetition_penalty {
            if rp.penalty > 0.0 && (rp.penalty - 1.0).abs() > f32::EPSILON {
                let start = if rp.window == 0 || rp.window >= history.len() {
                    0
                } else {
                    history.len() - rp.window
                };
                // Deduplicate tokens in the window so each repeated token is penalized once.
                let mut seen = Vec::new();
                for &tok in &history[start..] {
                    if tok < adjusted.len() && !seen.contains(&tok) {
                        seen.push(tok);
                        let val = adjusted[tok];
                        adjusted[tok] = if val > 0.0 {
                            val / rp.penalty
                        } else {
                            val * rp.penalty
                        };
                    }
                }
            }
        }

        // 2. Dispatch strategy.
        let (temp, top_k, top_p) = match self.strategy {
            SamplerStrategy::Greedy => return argmax(&adjusted),
            SamplerStrategy::Temperature(t) => (t, None, None),
            SamplerStrategy::TopK { k, temperature } => (temperature, Some(k), None),
            SamplerStrategy::TopP { p, temperature } => (temperature, None, Some(p)),
            SamplerStrategy::Combined {
                temperature,
                top_k,
                top_p,
            } => (temperature, top_k, top_p),
        };

        if temp <= 0.0 {
            return argmax(&adjusted);
        }

        // Scale logits by temperature and pair with token IDs.
        let inv_temp = 1.0 / temp;
        let mut candidates: Vec<(usize, f32)> = adjusted
            .iter()
            .enumerate()
            .map(|(id, &l)| (id, l * inv_temp))
            .collect();

        // Sort descending by logit, tie-breaking by ascending token ID for determinism.
        candidates.sort_by(|a, b| {
            b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0))
        });

        // Apply Top-K truncation before softmax.
        if let Some(k) = top_k {
            let keep = k.max(1).min(candidates.len());
            candidates.truncate(keep);
        }

        // Compute numerically stable softmax over remaining candidates.
        let max_logit = candidates[0].1;
        let mut sum_exp = 0.0f32;
        for (_, score) in candidates.iter_mut() {
            let p = expf(*score - max_logit);
            *score = p;
            sum_exp += p;
        }
        if sum_exp <= 0.0 || !sum_exp.is_finite() {
            return candidates[0].0;
        }
        let inv_sum = 1.0 / sum_exp;
        for (_, prob) in candidates.iter_mut() {
            *prob *= inv_sum;
        }

        // Apply Top-P (nucleus) truncation.
        if let Some(p_thresh) = top_p {
            let threshold = p_thresh.clamp(0.0, 1.0);
            let mut cum = 0.0f32;
            let mut keep = 0usize;
            for &(_, prob) in &candidates {
                cum += prob;
                keep += 1;
                if cum >= threshold {
                    break;
                }
            }
            candidates.truncate(keep.max(1));

            // Renormalize nucleus probabilities.
            let nuc_sum: f32 = candidates.iter().map(|(_, p)| *p).sum();
            if nuc_sum > 0.0 {
                let inv_nuc = 1.0 / nuc_sum;
                for (_, prob) in candidates.iter_mut() {
                    *prob *= inv_nuc;
                }
            }
        }

        // Draw deterministic uniform sample in [0, 1).
        let u = self.rng.next_f32();
        let mut cdf = 0.0f32;
        for &(id, prob) in &candidates {
            cdf += prob;
            if u < cdf {
                return id;
            }
        }
        candidates.last().map(|&(id, _)| id).unwrap_or(0)
    }
}

#[inline]
fn argmax(logits: &[f32]) -> usize {
    let mut best_id = 0usize;
    let mut best_val = f32::NEG_INFINITY;
    for (i, &v) in logits.iter().enumerate() {
        if v > best_val {
            best_val = v;
            best_id = i;
        }
    }
    best_id
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l2_norm(v: &[f32]) -> f32 {
        sqrtf(v.iter().map(|&x| x * x).sum())
    }

    #[test]
    fn rms_norm_produces_unit_rms_with_unit_weights() {
        let x = [3.0f32, -4.0, 1.5, 2.5, -0.5, 6.0, -2.0, 0.25];
        let w = [1.0f32; 8];
        let mut out = [0.0f32; 8];
        rms_norm(&x, &w, 1e-6, &mut out);

        let mean_sq: f32 = out.iter().map(|&v| v * v).sum::<f32>() / (out.len() as f32);
        assert!(
            (mean_sq - 1.0).abs() < 1e-5,
            "RMSNorm unit-weight mean square should be ~1.0, got {mean_sq}"
        );

        // Verify weight scaling linearity.
        let w2 = [2.0f32; 8];
        let mut out2 = [0.0f32; 8];
        rms_norm(&x, &w2, 1e-6, &mut out2);
        for i in 0..8 {
            assert!((out2[i] - 2.0 * out[i]).abs() < 1e-5);
        }
    }

    #[test]
    fn rope_preserves_head_l2_norm_and_pos0_is_identity() {
        let n_heads = 4;
        let head_dim = 16;
        let orig: Vec<f32> = (0..n_heads * head_dim)
            .map(|i| ((i as f32) * 0.37).sin() * 2.5)
            .collect();

        // Position 0 must be exact identity.
        let mut v0 = orig.clone();
        apply_rope(&mut v0, n_heads, head_dim, 0, 10000.0);
        for (a, b) in orig.iter().zip(v0.iter()) {
            assert!((a - b).abs() < 1e-6);
        }

        // Arbitrary positions must preserve each head's L2 norm.
        for &pos in &[1usize, 7, 42, 513] {
            let mut v = orig.clone();
            apply_rope(&mut v, n_heads, head_dim, pos, 10000.0);
            for h in 0..n_heads {
                let off = h * head_dim;
                let n_before = l2_norm(&orig[off..off + head_dim]);
                let n_after = l2_norm(&v[off..off + head_dim]);
                assert!(
                    (n_before - n_after).abs() < 1e-5,
                    "pos={pos} head={h} norm drift: {n_before} -> {n_after}"
                );
            }
        }
    }

    #[test]
    fn swiglu_ffn_matches_explicit_formula() {
        let x = [1.0f32, -2.0];
        let w_gate = [0.5, 0.25, -0.5, 1.0]; // [2, 2]
        let w_up = [1.0, 0.0, 0.0, 1.0]; // identity [2, 2]
        let w_down = [1.0, 2.0, -1.0, 0.5]; // [2, 2]
        let mut out = [0.0f32; 2];

        swiglu_ffn(&x, &w_gate, &w_up, &w_down, 2, 2, &mut out);

        let g0 = 0.5 * 1.0 + 0.25 * (-2.0); // 0.0
        let g1 = -0.5 * 1.0 + 1.0 * (-2.0); // -2.5
        let h0 = silu(g0) * 1.0;
        let h1 = silu(g1) * (-2.0);
        let exp0 = 1.0 * h0 + 2.0 * h1;
        let exp1 = -1.0 * h0 + 0.5 * h1;

        assert!((out[0] - exp0).abs() < 1e-6);
        assert!((out[1] - exp1).abs() < 1e-6);
    }

    #[test]
    fn tiny_transformer_autoregressive_generation_is_deterministic() {
        let cfg = TransformerConfig {
            vocab_size: 32,
            hidden_size: 16,
            intermediate_size: 32,
            n_layers: 2,
            n_heads: 4,
            n_kv_heads: 2,
            head_dim: 4,
            rms_norm_eps: 1e-5,
            rope_theta: 10000.0,
            max_seq_len: 64,
            kv_block_size: 4,
            kv_quant_mode: KvQuantMode::F32,
            kv_window_size: Some(12),
            kv_max_memory_bytes: 65536,
        };

        let model = LocalTransformer::new_deterministic(cfg.clone(), 42).unwrap();
        let prompt = [1usize, 5, 12, 3];

        let mut sampler_a = TokenSampler::top_k(5, 0.8, 12345).with_repetition_penalty(1.2, 8);
        let mut sampler_b = TokenSampler::top_k(5, 0.8, 12345).with_repetition_penalty(1.2, 8);

        let gen_a = model.generate(&prompt, 12, &mut sampler_a).unwrap();
        let gen_b = model.generate(&prompt, 12, &mut sampler_b).unwrap();

        assert_eq!(gen_a.len(), 12);
        assert_eq!(gen_a, gen_b, "generation must be bit-for-bit deterministic");
        for &tok in &gen_a {
            assert!(tok < cfg.vocab_size);
        }

        // Also verify step-by-step forward_step updates KV cache and respects sliding window.
        let mut cache = model.create_kv_cache().unwrap();
        for pos in 0..16 {
            let logits = model.forward_step(pos % cfg.vocab_size, pos, &mut cache).unwrap();
            assert_eq!(logits.len(), cfg.vocab_size);
            assert!(logits.iter().all(|v| v.is_finite()));
        }
        assert_eq!(cache.seq_len(0), 12);
        assert_eq!(cache.evicted_tokens(0), 4);
    }

    #[test]
    fn sampler_greedy_and_repetition_penalty_invariants() {
        let logits = [0.1f32, 3.5, 2.0, -1.0, 3.4];
        let mut greedy = TokenSampler::greedy();
        assert_eq!(greedy.sample(&logits, &[]), 1);

        // With repetition penalty 2.0 on token 1, its logit becomes 1.75 < 3.4 (token 4).
        let mut penalized = TokenSampler::greedy().with_repetition_penalty(2.0, 4);
        assert_eq!(penalized.sample(&logits, &[0, 1]), 4);

        // Window=1 only sees the last token (0), so token 1 is NOT penalized.
        let mut windowed = TokenSampler::greedy().with_repetition_penalty(2.0, 1);
        assert_eq!(windowed.sample(&logits, &[1, 0]), 1);
    }

    #[test]
    fn sampler_topk_and_topp_invariants() {
        // Logits where tokens {3, 7, 1} are the clear top-3.
        let logits = [-5.0f32, 2.0, -4.0, 4.0, -6.0, -3.0, -7.0, 3.0];

        // Top-K = 3 must NEVER emit any token outside {3, 7, 1}.
        let mut topk = TokenSampler::top_k(3, 1.0, 999);
        let allowed_k = [3usize, 7, 1];
        for _ in 0..200 {
            let tok = topk.sample(&logits, &[]);
            assert!(
                allowed_k.contains(&tok),
                "TopK(3) emitted out-of-set token {tok}"
            );
        }

        // Top-P = 0.85: softmax([4, 3, 2, ...]) has p(3) ≈ 0.665, p(7) ≈ 0.245
        // -> cumulative after {3, 7} is ≈ 0.91 >= 0.85, so nucleus is strictly {3, 7}.
        let mut topp = TokenSampler::top_p(0.85, 1.0, 777);
        let allowed_p = [3usize, 7];
        let mut saw_3 = false;
        let mut saw_7 = false;
        for _ in 0..200 {
            let tok = topp.sample(&logits, &[]);
            assert!(
                allowed_p.contains(&tok),
                "TopP(0.85) emitted token {tok} outside nucleus {{3, 7}}"
            );
            if tok == 3 {
                saw_3 = true;
            }
            if tok == 7 {
                saw_7 = true;
            }
        }
        assert!(saw_3 && saw_7, "TopP(0.85) should sample both tokens in nucleus");
    }
}
