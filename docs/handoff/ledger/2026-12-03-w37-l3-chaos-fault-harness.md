# Wave 37 Lane 3 (W37-L3) Handoff Ledger — Microkernel Fault-Injection & Chaos Recovery Proof Suite

- **Date:** 2026-12-03
- **Wave / Lane:** Wave 37 / Lane 3 (`W37-L3`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Branch:** `next-wave/w37-l3-chaos-fault-harness`
- **Base Commit:** `80ae4407f`

## Deliverables

1. **`tests/chaos_service_recovery.rs`** (`#![forbid(unsafe_code)]`):
   Standalone SexOS Microkernel Fault-Injection & Chaos Recovery Proof Suite directly importing the live production server and Collar modules via `#[path = "../..."]`:
   - `servers/sexfiles/src/web_storage_store.rs`
   - `servers/sexdisplay/src/webgpu_surface_bridge.rs`
   - `servers/sexbell/src/webrtc_voice_bridge.rs`
   - `servers/sexnet/src/kaleidoscope_transport.rs`
   - `crates/sex-web/src/collar_web_permissions.rs`

   Implements **12 chaos fault-injection & recovery `#[test]` scenarios**:
   1. `chaos_sexdisplay_crash_and_swapchain_reattach`: Kills compositor mid-frame while 3 WebGPU surfaces (120 Hz BGRA, 240 Hz HDR10 RGBA16F, 60 Hz BGRA) are in-flight -> verifies fail-closed stale ID rejection, clean surface re-registration, monotonic fence reset from `seq = 1`, and zero stale-slot corruption.
   2. `chaos_sexbell_crash_preserves_collar_mic_shutter`: Kills `SexBell` audio server while Hardware Collar Mic Shutter lock is engaged -> verifies fail-closed hydration across restart, bit-exact `0` silence (`SILENT_QUANTUM`) over 16 consecutive `2.67 ms` quanta, and software unlock rejection (`HardwareShutterLocked`).
   3. `chaos_sexfiles_crash_mid_write_preserves_aead_and_shred`: Injects mid-write torn ciphertext corruption and a crash replay during `clear_site_data` -> verifies untampered blobs decrypt cleanly, tampered blobs fail closed (`AuthenticationFailed`), and shredded origins remain permanently unrecoverable (`KeyEpochMismatch` + forged-epoch `AuthenticationFailed`).
   4. `chaos_sexnet_crash_drains_pools_and_preserves_ssrf_wall`: Kills `SexNet` under active H2/H3 streams -> verifies clean stream reset/teardown, pool recovery, and intact SSRF private-IP wall across loopback, RFC 1918, IPv6 loopback, cloud metadata (`169.254.169.254`, `fd00:ec2::254`), and IPv4-mapped IPv6 (`::ffff:127.0.0.1`).
   5. `chaos_collar_token_revocation_storm`: Drives a rapid tab-crash, background-tab suspension, and hardware privacy shutter toggle storm across 100 concurrent tabs (200 tokens & 200 live streams) -> verifies zero leaked capabilities, dark privacy LED, and unbroken SHA-256 hash-chained `PermissionAuditRing::verify_chain()` across ring wraparound.
   6. `chaos_cascading_multi_server_restart_budget`: Models SexOS microkernel supervisor exponential backoff (`100 -> 200 -> 400 -> 800 ms`), sliding-window restart-budget cap (`MAX_RESTARTS_PER_WINDOW`), safe A/B `hotswap` fallback (`SlotA -> SlotB`), and safe-mode quarantine preventing infinite crash loops.
   7. `chaos_sexdisplay_hdr10_and_quota_exhaustion_recovery`: Exhausts `MAX_SURFACES_PER_CLIENT`, reaps crashed client surfaces, rejects invalid `P010Hdr10` metadata, and verifies clean 240 Hz HDR10 recovery.
   8. `chaos_sexbell_ring_overrun_underrun_storm_and_aec_alignment`: Floods render rings into overrun, starves capture rings into concealed silence underrun, verifies Q15 soft-clipping never wraps around, and verifies sequence-aligned AEC `far_end_ref_q15`.
   9. `chaos_sexfiles_disk_pressure_eviction_preserves_persistent_origin`: Drives `WebStorageVault` into tight global disk pressure -> verifies `HttpCache` evicts first and `PersistentStorage` origins are never silently evicted (`GlobalCapacityExceeded`).
   10. `chaos_sexnet_flow_control_backpressure_and_codel_congestion_storm`: Saturates send windows (`FlowControlBackpressure`), triggers CoDel sojourn drops on stale `BackgroundFetch` while preserving strict `InteractiveDocument` priority, and recovers via `grant_send_window`.
   11. `chaos_collar_confused_deputy_cross_tab_and_tampered_token_storm`: Rejects insecure HTTP grants, cross-origin, cross-tab, cross-permission, tampered-HMAC, expired, and replayed `AllowOnce` tokens with intact audit chain.
   12. `chaos_full_microkernel_simultaneous_blackout_and_ordered_recovery`: Simultaneously faults all 5 production subsystems and verifies ordered supervisor recovery (`Collar -> SexFiles -> SexNet -> SexBell -> SexDisplay`).

2. **`docs/handoff/ledger/2026-12-03-w37-l3-chaos-fault-harness.md`** (this ledger).

## Verification

Command:
```sh
rustc --edition=2021 --test -D warnings tests/chaos_service_recovery.rs -o /tmp/w37_l3_chaos && /tmp/w37_l3_chaos
```

Result:
- **Compiler warnings:** `0` (`-D warnings` clean)
- **Tests:** `62 passed; 0 failed; 0 ignored` (12 chaos fault-injection & recovery tests + 50 imported production module unit tests)
- **Runtime:** `0.02s`
