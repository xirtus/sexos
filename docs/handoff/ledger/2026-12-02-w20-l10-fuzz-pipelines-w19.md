# W20-L10: SexDisplay Compositor & SexNet Pipeline Fuzz Targets

- **Lane / Branch**: `W20-L10` / `next-wave/w20-l10-fuzz-pipelines-w19`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l10-fuzz-ota-hygiene`
- **Scope**: Added 2 new `libfuzzer-sys` fuzz targets for the Wave 19 `sexdisplay` and `sexnet` pipelines, bringing CI fuzz bins from 45 to **47** (73 total / 73 seeded fuzz targets).

## Changes
1. **`fuzz/fuzz_targets/fuzz_sexdisplay_compositor.rs`**:
   - Imports `servers/sexdisplay/src/{damage_regions,cursor_plane,vrr_pacer,hdr_gamut,subpixel_text,live_compositor}.rs` via `#[path = ...]` (zero modifications to `no_std` server crates).
   - Fuzzes `DamageRegion<16>` / `DamageRegion<4>` union/subtract/clip/coalesce & bandwidth stats, `CursorPlane` clipping & pixel-exact save-under restore, `VrrPacer` LFC & OLED slew bounds, HDR10 PQ/HLG LUTs & Display-P3 <-> sRGB gamut clipping, LCD RGB/BGR 5-tap FIR subpixel text blending, and `LiveCompositor` idle / cursor-only / partial-damage / HDR / VRR cycles with arbitrary byte slices.
2. **`fuzz/fuzz_targets/fuzz_sexnet_pipeline.rs`**:
   - Imports `servers/sexnet/src/{wireguard_fast,doh_doq,qos_shaper,net_pipeline}.rs` via `#[path = ...]`.
   - Fuzzes WireGuard Type-4 header decode, `ReplayWindow` 256-bit anti-replay sliding window, `AllowedIp` LPM (IPv4/IPv6), `WgPeerTable` & `SessionKeyState`, RFC 8484 DoH GET/POST/chunked decode & RFC 9250 DoQ incremental stream framing, `UpstreamResolverState` failover/circuit breaker, `QosShaper` strict-priority/DRR/CoDel/TokenBucket, and unified `SexNetPipeline` egress/ingress/DNS cycles with arbitrary byte slices.
3. **`fuzz/Cargo.toml` & `.github/workflows/assurance.yml`**:
   - Registered `fuzz_sexdisplay_compositor` and `fuzz_sexnet_pipeline` in `fuzz/Cargo.toml` and both the `cargo check --locked` and time-capped `cargo fuzz run` lists in `.github/workflows/assurance.yml` (**47** CI fuzz bins).
   - Added `servers/sexdisplay/**` and `servers/sexnet/**` path triggers to `pull_request` and `push` in `.github/workflows/assurance.yml`.
4. **Seed Corpora (4 seeds each)**:
   - `fuzz/seeds/fuzz_sexdisplay_compositor/`: `seed_damage_regions_occlusion.bin`, `seed_cursor_plane_hidpi_save_under.bin`, `seed_vrr_hdr_p3_subpixel.bin`, `seed_live_compositor_full_cycle.bin`.
   - `fuzz/seeds/fuzz_sexnet_pipeline/`: `seed_wireguard_lpm_replay.bin`, `seed_doh_doq_framing_failover.bin`, `seed_qos_codel_drr_shaper.bin`, `seed_net_pipeline_e2e.bin`.

## Verification
- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings in both new targets).
- `ruby -ryaml -e "YAML.safe_load(File.read('.github/workflows/assurance.yml'))"`: **PASS** (valid YAML; 6 jobs).
- `python3 scripts/tests/test_competitive_matrix.py -v`: **6/6 PASS** (`ci_fuzz_bin_count=47`, `total_fuzz_targets=73`, `seeded_fuzz_targets=73`).
