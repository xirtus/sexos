# Wave 26 Lane 2 — Pure-Rust Local Transformer & Paged KV-Cache FlashAttention

- **Date**: 2026-12-02
- **Branch**: `next-wave/w26-l2-transformer-kv-cache`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Scope**: `crates/gemini-client/`, workspace manifest (`Cargo.toml`, `Cargo.lock`)

## Summary

Added `#![no_std]` + `alloc` pure-Rust decoder-only transformer inference and paged KV-cache FlashAttention-lite primitives in `crates/gemini-client/`:

1. **Paged KV-Cache & Online-Softmax GQA FlashAttention-lite (`crates/gemini-client/src/kv_cache_flash.rs`)**:
   - `PagedKvCache`, `KvBlock`, `KvQuantMode::{F32, Int8}`, `KvCacheError`: block-allocated per-layer KV storage with symmetric per-head Int8 quantization, multi-sequence prefix sharing via ref-counted copy-on-write blocks (`fork_sequence`, `release_sequence`), sliding-window eviction (`window_size`), and strict memory-budget enforcement (`max_memory_bytes`).
   - `gqa_flash_attention` & `gqa_flash_attention_paged`: numerically stable online-softmax tiled Grouped-Query FlashAttention-lite with causal masking and running max/sum rescaling (`O(tile_size + head_dim)` auxiliary memory, O(1) in sequence length).
2. **Decoder-Only Local Transformer & Deterministic Sampler (`crates/gemini-client/src/local_transformer.rs`)**:
   - `TransformerConfig`, `TransformerLayerWeights`, `LocalTransformer`, `rms_norm`, `apply_rope` (half-split rotary positional embeddings), `silu`, `swiglu_ffn`, single-token autoregressive `forward_step` / `forward_step_for_seq` backed by `PagedKvCache`, and end-to-end `generate`.
   - `TokenSampler`, `SamplerStrategy::{Greedy, Temperature, TopK, TopP, Combined}`, `RepetitionPenalty`, and deterministic `Pcg32` RNG.
3. **Crate Integration (`crates/gemini-client/src/lib.rs`, `crates/gemini-client/Cargo.toml`, `Cargo.toml`, `Cargo.lock`)**:
   - Exported `pub mod kv_cache_flash;` and `pub mod local_transformer;`.
   - Registered `crates/gemini-client` in workspace members, replaced unused SexOS-only deps (`sex-pdx`, `sex-rt`, `libsys`) with `libm = "0.2"` (already locked in `Cargo.lock`) for `#![no_std]` IEEE-754 math and host testability.

## Verification

- `cargo check --locked -p gemini-client`: **pass, 0 warnings in `gemini-client`**
- `cargo test --locked -p gemini-client`: **11 passed, 0 failed, 0 ignored**
  - `kv_cache_flash::tests`: **5 passed** (FlashAttention-lite `< 1e-5` parity vs naive across tile sizes and extreme logits, paged F32/Int8 parity, sliding-window + memory-cap eviction, prefix sharing + COW)
  - `local_transformer::tests`: **6 passed** (RMSNorm unit variance, RoPE norm preservation & pos-0 identity, SwiGLU FFN formula parity, deterministic tiny-transformer autoregressive generation, Greedy + RepetitionPenalty + TopK + TopP invariants)
