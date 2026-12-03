# W22-L10 Handoff Ledger — X9 Fabric Tether & Store Delta / USB HID Fuzz Targets (51 CI Fuzz Bins)

- **Date:** 2026-12-02
- **Lane:** W22-L10 (`next-wave/w22-l10-fuzz-x9-store-hid`)
- **Milestone:** Crossed **50+ CI fuzz bins** (`49 -> 51` CI fuzz bins; `77` total seeded fuzz targets).

## Summary of Changes

1. **New Fuzz Target: `fuzz/fuzz_targets/fuzz_x9_fabric_tether.rs`**
   - Uses `#[path = ...]` to wire pure `#![no_std]` + `alloc` modules from `apps/tether/src/`:
     - `x9_proto.rs`: `SXP9` frame decode/checksum, `CompoundBatch` 1-RTT multi-op batches, and `SXUI` presentation-only scene graphs.
     - `remote_display.rs`: `SXRD` damage frames, RLE + delta-XOR RGBA8888 tile codec, `TileDamageDetector`, `BandwidthGovernor`, and `SXIN` remote input events.
     - `remote_audio.rs`: IMA-ADPCM 4:1 stereo codec, `XA` RTP-lite framing, and adaptive `JitterBuffer` with PLC fade/repeat concealment.
     - `render_offload.rs`: `SXRO` `RenderJobSpec` RPC framing, dual FNV-1a/SHA-256 `ChunkDigest`, and `OffloadScheduler` work-stealing/reaping.
     - `fabric_session.rs`: `X9FabricSession` 4-tier priority multiplexing (`Input > Audio > Display > RenderOffload`), `SXFC` control frames, congestion throttling, and seamless reconnect resume.
2. **New Fuzz Target: `fuzz/fuzz_targets/fuzz_store_delta_usb_hid.rs`**
   - Uses `#[path = ...]` to wire pure `#![no_std]` modules from `apps/store/src/` and `servers/sexusb/src/`:
     - `delta_patch.rs`: `SXDP` binary delta header/varint/op-stream decoding, `compute_delta`, `apply_delta_bounded`, `apply_delta_bytes`, and SHA-256 pre/post-image verification.
     - `sig_verify.rs`: `SXMF` canonical manifest digests, `TrustStore` M-of-N threshold verification, key rotation/revocation/expiry, and monotonic security-epoch anti-rollback staging/rollback.
     - `hid_descriptor.rs`: USB HID 1.11 `parse_hid_report_descriptor` (Main/Global/Local items, Push/Pop, Collections, Report IDs) and bounds-checked signed/unsigned `extract_field_value`.
3. **CI & Cargo Registration**
   - Registered `fuzz_x9_fabric_tether` and `fuzz_store_delta_usb_hid` in `fuzz/Cargo.toml` (no `Cargo.lock` or external dependency changes needed).
   - Registered both targets in `.github/workflows/assurance.yml` (`cargo check --locked` and time-capped fuzz smoke loop), bringing CI fuzz bins from **49 to 51**.
   - Added `apps/tether/**`, `apps/store/**`, and `servers/sexusb/**` path triggers to both `pull_request` and `push` triggers in `.github/workflows/assurance.yml`.
4. **Seed Corpora (8 files total)**
   - `fuzz/seeds/fuzz_x9_fabric_tether/`: `sxp9_sxui_frame.bin`, `sxrd_damage_tile.bin`, `xa_adpcm_packet.bin`, `sxro_render_job.bin`.
   - `fuzz/seeds/fuzz_store_delta_usb_hid/`: `sxdp_delta_patch.bin`, `sxmf_manifest_seed.bin`, `usb_hid_mouse_desc.bin`, `usb_hid_gamepad_desc.bin`.

## Verification

- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings in `sexos-fuzz`, finished in 1.93s).
- `ruby -ryaml -e "YAML.load_file('.github/workflows/assurance.yml')"`: **PASS** (valid YAML; all 6 jobs present).
- `python3 scripts/tests/test_competitive_matrix.py`: **PASS** (`6/6` tests OK; `ci_fuzz_bin_count=51`, `total_fuzz_targets=77`, `seeded_fuzz_targets=77`).
