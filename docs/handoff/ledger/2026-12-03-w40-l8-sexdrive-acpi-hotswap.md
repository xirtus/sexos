# Wave 40 Lane 8 (W40-L8) Handoff Ledger — `SexDrive` NVMe Block-Driver Zero-Drop Live Hotswap State Capsule

- **Date:** 2026-12-03
- **Wave / Lane:** Wave 40 / Lane 8 (`W40-L8`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Branch:** `next-wave/w40-l8-sexdrive-acpi-hotswap`
- **Base Commit:** `307894210` (`chore(wave-39): SexOS 1.0 GA Sign-Off (12/12 formal, 20/20 gates, 85 CI fuzz bins, 25/25 clean ELFs)`)

## Deliverables

1. **`servers/sexdrive/src/hotswap_state.rs`** — **`SexDrive` NVMe Block-Driver Zero-Drop Live Hotswap State Capsule**:
   - Pure-integer (`+soft-float` safe), `#![no_std]` + `alloc` compatible, `#![forbid(unsafe_code)]`, zero external dependencies.
   - Public types & API: `DriveHotswapCapsule`, `NamespaceGeometry`, `PreservedNvmeQueuePair`, `PreservedTrimRange`, `PreservedSmartCounters`, `DriveHotswapError`, `validate_capsule`, `export_drive_state`, `hydrate_drive_state`, and `sha256`.
   - **In-Flight DMA Barrier Drain:** Strictly requires `in_flight_io_count == 0` on both export and hydration, returning `DriveHotswapError::InFlightDmaActive` if any NVMe DMA command is still active so hardware DMA can never corrupt a swapped driver.
   - **NVMe Queue Pair Preservation & Bounds Checks:** Preserves `qid`, `queue_depth`, `sq_tail`, `sq_head`, `cq_head`, `phase_bit`, `sq_base_phys`, `cq_base_phys`, and `irq_vector` while rejecting duplicate QIDs, invalid depths (`0` or `> 65,536`), and out-of-bounds indices (`sq_tail >= queue_depth`, `sq_head >= queue_depth`, `cq_head >= queue_depth`).
   - **Pending TRIM, SMART & Namespace Geometry Preservation:** Preserves pending NVMe Dataset Management (TRIM/discard) LBA ranges (validated against `start_lba + block_count <= total_lbas`), SMART wear/temperature/error counters, and namespace geometry (`nsid`, power-of-two `lba_size_bytes`, `total_lbas`, `max_transfer_blocks`, `write_cache_enabled`).
   - **Deterministic Binary Codec + FIPS 180-4 SHA-256:** Canonical little-endian framing (`SXDH` v1 header + payload + trailing 32-byte SHA-256 digest verified in constant time).
   - **10 Unit Tests** covering DMA active refusal, clean export/hydrate after drain, SQ/CQ index & phase-bit preservation, out-of-bounds queue index & depth rejection, duplicate QID rejection, TRIM & SMART preservation + OOB TRIM rejection, SHA-256 tamper refusal, forged capsule invariant rejection, header/truncation rejection, and NIST FIPS 180-4 SHA-256 vectors.

2. **`servers/sexdrive/src/nvme_pipeline.rs`** — **Unified `#![no_std]` `sexdrive` NVMe Pipeline**:
   - Mounts `#[path = "hotswap_state.rs"] pub mod hotswap_state;`.
   - Implements `NvmeDrivePipeline` (`submit_io`, `complete_io` with CQ phase-bit wrap-around, `enqueue_trim`, `export_hotswap_capsule`, `hydrate_from_capsule`) plus an end-to-end DMA drain & zero-drop `hotswap` unit test.

3. **`docs/handoff/ledger/2026-12-03-w40-l8-sexdrive-acpi-hotswap.md`** (this ledger).

## Verification

Commands run in `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`:

```sh
rustc --edition=2021 --test -D warnings servers/sexdrive/src/hotswap_state.rs -o /tmp/w40_l8_test && /tmp/w40_l8_test
rustc --edition=2021 --test -D warnings servers/sexdrive/src/nvme_pipeline.rs -o /tmp/w40_l8_pipe && /tmp/w40_l8_pipe
```

Results:
- **`hotswap_state.rs` (`-D warnings`):** `PASS` — 0 warnings, `10 passed; 0 failed; 0 ignored`.
- **`nvme_pipeline.rs` (`-D warnings`):** `PASS` — 0 warnings, `11 passed; 0 failed; 0 ignored`.
- **Scope Check:** Only the 3 allowed files created/modified inside `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite` on branch `next-wave/w40-l8-sexdrive-acpi-hotswap`; zero remote pushes.
