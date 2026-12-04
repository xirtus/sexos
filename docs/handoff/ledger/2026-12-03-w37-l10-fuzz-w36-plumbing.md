# Wave 37 Lane 10 Handoff Ledger — Wave 36 Live Plumbing Fuzz Targets

- **Date:** 2026-12-03
- **Wave / Lane:** W37-L10 (`fuzz-ota-hygiene`)
- **Branch:** `next-wave/w37-l10-fuzz-w36-plumbing`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l10-fuzz-ota-hygiene`

## Summary of Changes

Added 2 new Wave 36 Live Plumbing libFuzzer harnesses, 10 realistic seed files (5 per target), and CI workflow registration, bringing:
- **CI fuzz bins (`.github/workflows/assurance.yml`):** `79` -> **`81`**
- **`fuzz/Cargo.toml` `[[bin]]` targets:** `105` -> **`107`**
- **Seeded fuzz target directories (`fuzz/seeds/`):** `105` -> **`107`**

### New Fuzz Targets

1. **`fuzz/fuzz_targets/fuzz_sexnet_display_bell_files_pipe.rs`**
   - `servers/sexnet/src/kaleidoscope_transport.rs`: Fuzzes `KaleidoscopeNetBridge`, `DnsCache` (DoH/DoQ positive & negative caching), connection pooling/coalescing, flow-control windows, and QoS/CoDel/DRR scheduling; strictly asserts SSRF blocking for loopback, RFC 1918, CGNAT, link-local, IPv4-mapped IPv6, and cloud metadata IPs (`169.254.169.254`, `100.100.100.200`, `fd00:ec2::254`).
   - `servers/sexdisplay/src/webgpu_surface_bridge.rs`: Fuzzes `SurfaceSwapchainRegistry`, triple-buffered SHM/DMA-BUF swapchain creation, damage clipping, VRR pacing, and HDR10 metadata; strictly asserts fence monotonicity (`seq == 0` rejected, stale/equal `seq` rejected, regressed `submitted_us` rejected).
   - `servers/sexbell/src/webrtc_voice_bridge.rs`: Fuzzes `WebRtcVoiceBridge` multi-tab 48 kHz 128-sample Q15 duplex mixing and AEC reference alignment; strictly asserts `HardwareMicShutter` bit-exact zeroing (`SILENT_QUANTUM`) on both `process_duplex_into_stereo`/`process_duplex_quantum` and per-tab `pop_tab_capture_aec`, plus `HardwareShutterLocked` enforcement.
   - `servers/sexfiles/src/web_storage_store.rs`: Fuzzes `WebStorageVault` across `IndexedDb`, `HttpCache`, `CacheStorage`, and `Opfs` with quotas and LRU eviction; strictly asserts AEAD tamper rejection (`AuthenticationFailed`) and cryptographic `clear_site_data` key-epoch rotation & unrecoverability.
   - **Seeds:** 5 realistic binary seeds in `fuzz/seeds/fuzz_sexnet_display_bell_files_pipe/`.

2. **`fuzz/fuzz_targets/fuzz_qupid_tether_fetch_brootlite.rs`**
   - `apps/play/src/dmabuf_4k60_bridge.rs`: Fuzzes `QupidCinemaPipeline::ingest_sxch_bytes`, `DmaBufFrameDescriptor::validate`, `CinemaFrameQueue`, `SubtitleSyncState`, and `DisplayCapabilities::resolve_tonemap_mode` / `tonemap_nits_to_sdr_u8` (asserting SDR displays never pass through raw HDR10 PQ/BT.2020).
   - `apps/tether/src/x9_wireguard_tunnel.rs`: Fuzzes `X9WireGuardTunnel` handshake, fragmentation/MTU enforcement (`<= TUNNEL_MTU`), `AntiReplayWindow`, and `poll_timers`; strictly asserts AEAD tamper rejection (without poisoning the replay window) and duplicate replay rejection (`ReplayRejected`).
   - `apps/kaleidoscope/src/live_fetch_pipeline.rs`: Fuzzes `LiveFetchPipeline::fetch` across HSTS, RFC 9111 cache, CORS, redirects, `Content-Encoding`, and `AbortController`; strictly asserts redirect loop cap (`TooManyRedirects`) and decompression bomb refusal (`DecompressionBomb`).
   - `apps/brootlite/src/theater_handoff.rs`: Fuzzes `TheaterLaunchPacket::decode`, `TheaterHandoffBridge`, and `ResumeBookmarkStore`; strictly asserts `SXTH` v1 CRC-32 tamper rejection and Collar capability token expiry & signature verification.
   - **Seeds:** 5 realistic binary seeds in `fuzz/seeds/fuzz_qupid_tether_fetch_brootlite/`.

### CI & Manifest Updates
- Registered both `[[bin]]` targets in `fuzz/Cargo.toml` (leaving `fuzz/Cargo.lock` untouched).
- Registered both targets in `.github/workflows/assurance.yml` (`cargo check --locked` bin list and time-capped fuzz smoke loop) and added `servers/sexbell/**` to `pull_request` / `push` trigger paths.

## Verification Results

- `cd fuzz && cargo check --locked`: **PASS** (0 errors; 0 warnings in new targets; `fuzz/Cargo.lock` unmodified)
- `ruby -ryaml -e "YAML.load_file('.github/workflows/assurance.yml'); puts 'YAML OK'"`: **PASS** (`YAML OK`)
- `python3 -m unittest scripts/tests/test_competitive_matrix.py scripts/tests/test_wave22_architecture_invariants.py scripts/tests/test_wave29_rc_gate.py scripts/tests/test_kaleidoscope_conquest_gate.py`: **PASS** (`Ran 24 tests ... OK`)
- Count verification: `assurance.yml` `--bin` count = `81`, `assurance.yml` loop targets = `81`, `fuzz/Cargo.toml` `[[bin]]` = `107`, `fuzz/seeds/` dirs = `107`.
