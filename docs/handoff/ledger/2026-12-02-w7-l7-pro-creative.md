# Wave 7, Lane 7 — Moan Audio DAG, Splicy Render Cache & Polyamour SAH BVH

- **Branch**: `next-wave/w7-l7-pro-creative`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`
- **Write Scope**: `apps/moan/`, `apps/splicy/`, `apps/polyamour/`, `docs/handoff/ledger/2026-12-02-w7-l7-pro-creative.md`

## Summary of Changes

1. **Moan Audio Routing DAG with Plugin Delay Compensation (`apps/moan/src/audio_graph.rs`, `apps/moan/src/lib.rs`)**:
   - Implemented `no_std` + `alloc` zero-alloc-on-process `AudioGraph` with `AudioNode`, `AudioEdge`, `CompiledPlan`, and `GraphError`.
   - Deterministic Kahn's topological sort with cycle detection (`GraphError::CycleDetected`, including self-loops and multi-node cycles).
   - Automatic Plugin Delay Compensation (PDC): computes longest-path cumulative arrival/departure latencies and inserts exact `bus_delay_samples` pre-allocated stereo ring-buffer `DelayLine`s on faster parallel branches so drums, vocals, and auxiliary buses arrive phase-coherent.
   - Pre-allocates all node scratch buffers and delay lines during `compile(max_block_size)` so `process_block` performs zero heap allocations, with lock-free bus summing and `no_std` Padé `tanh` `soft_clip` protection on the master bus (`soft_clip`, `soft_clip_stereo`, `stereo_to_pcm_frame`).
   - Added 5 host unit tests covering topological ordering & cycle rejection, parallel bus PDC phase-coherence (drums vs 64-sample lookahead vocals), multi-stage diamond DAG PDC alignment, soft-clip saturation protection, and multi-block ring-buffer continuity + bypass latency recomputation.

2. **Splicy Content-Hashed Dirty-Frame Render Cache & Tile Scheduler (`apps/splicy/src/render_dag.rs`, `apps/splicy/src/lib.rs`)**:
   - Implemented `no_std`-compatible `#![forbid(unsafe_code)]` `FrameKey`, `FrameDescriptor`, `hash_frame_key`, `hash_effect_stack`, `TileJob`, `schedule_horizontal_tiles`, `RenderCacheConfig`, `RenderedFrame`, `FrameDisposition`, `RenderPlan`, and `RenderFrameCache`.
   - Hashes `(clip_id, source_frame, effect_stack_hash, grade_hash)` into a deterministic 64-bit `FrameKey` using SplitMix64 avalanche mixing.
   - `plan_timeline_render` skips re-rendering unchanged frames (cache hits + in-batch deduplication) and splits dirty frames into balanced horizontal `TileJob` bands across `worker_count` workers (`max_h - min_h <= 1`, contiguous `[0..height)` coverage, no empty tiles).
   - Enforces dual entry-count and byte-budget LRU eviction and provides `commit_tiles` for reassembling rendered tiles into the cache.
   - Re-exported all public types and functions from `apps/splicy/src/lib.rs`.
   - Added 4 host unit tests covering hash determinism/sensitivity, dirty-frame skipping on re-export, balanced horizontal tile scheduling across edge cases, and LRU eviction + tile commit round-trips.

3. **Polyamour SAH BVH & 6-Plane Frustum Culling (`apps/polyamour/src/bvh.rs`, `apps/polyamour/src/lib.rs`)**:
   - Implemented `Bvh`, `BvhNode`, `BvhTriangle`, `triangles_from_mesh`, `Ray`, `RayHit`, `Plane`, `Frustum`, and `FrustumTest` using `sex_3d::math::{Aabb, Mat4, Vec3}`.
   - Binned Surface-Area-Heuristic (12 bins across X/Y/Z) BVH construction with flat 32-byte `BvhNode` layout and in-place primitive partitioning.
   - Zero-allocation iterative stack-based O(log N) `raycast` using slab ray-AABB tests, front-to-back child ordering, and double-sided Möller–Trumbore ray-triangle intersection.
   - 6-plane view-frustum culling (`frustum_cull`, `frustum_cull_objects`, `Frustum::from_view_proj`, `Frustum::from_aabb`) with early subtree rejection and early subtree acceptance.
   - Added 5 host unit tests verifying exact `raycast` parity against brute-force O(N) over 1,200 triangles and 400 rays, edge cases (empty/single/axis-aligned/clamped `t`), exact `frustum_cull` parity across all 6 planes, `Mat4` view-projection frustum extraction, and `sex_3d::Mesh` cube picking.

## Verification Results

- `cargo test --locked --no-default-features -p moan --lib`: **PASS** (8 passed, 0 failed — includes 5 `audio_graph` tests; `--no-default-features` used on macOS aarch64 host because default `sexos` feature pulls x86_64 `sex-pdx` inline asm)
- `cargo test --locked --no-default-features --lib -p splicy`: **PASS** (40 passed, 0 failed — includes 4 `render_dag` tests)
- `cargo test --locked --release -p polyamour --lib`: **PASS** (193 passed, 0 failed, 1 ignored — includes 5 `bvh` tests)
