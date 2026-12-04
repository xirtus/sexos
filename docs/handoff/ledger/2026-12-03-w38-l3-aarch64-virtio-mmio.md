# Wave 38 Lane 3 (W38-L3) Handoff Ledger — `aarch64` VirtIO 1.2 MMIO Transport & Split Virtqueue Engine

- **Date:** 2026-12-03
- **Wave / Lane:** Wave 38 / Lane 3 (`W38-L3`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Branch:** `next-wave/w38-l3-aarch64-virtio-mmio`
- **Base Commit:** `44c0473f0`

## Deliverables

1. **`crates/sex-arch-aarch64/src/virtio_mmio.rs`** (`#![forbid(unsafe_code)]`, pure `no_std` + `alloc`, zero external crate dependencies, pure integer math):
   - **VirtIO 1.2 MMIO v2 Header & Transport (`VirtioMmioHeader`, `VirtioDeviceId`, `MmioBus`, `VirtioMmioTransport`):**
     - Validates `VIRTIO_MMIO_MAGIC` (`0x7472_6976`), modern `VIRTIO_MMIO_VERSION_MODERN` (`2`), and device IDs (`Net(1)`, `Block(2)`, `Console(3)`, `Rng(4)`, `Gpu(16)`, `Input(18)`, `Sound(25)`), with QEMU `virt` slot address (`0x0A00_0000 + slot * 0x200`) and GIC SPI INTID (`48 + slot`) helpers.
     - Enforces the exact VirtIO 1.2 §3.1.1 initialization state machine (`Reset -> Acknowledge -> Driver -> FeaturesOk -> DriverOk | Failed`), mandating `VIRTIO_F_VERSION_1` (bit 32), verifying driver-required feature masks, checking `STATUS_FEATURES_OK` read-back acceptance, validating Split Virtqueue physical ring alignments (16/2/4-byte) and `QueueNumMax`, and transitioning to `Failed` with `STATUS_FAILED` on any negotiation or device fault.
   - **Split Virtqueue Engine (`SplitVirtqueue`, `VirtqDesc`, `VirtqBuffer`, `VirtqUsedElem`, `VRING_DESC_F_NEXT`, `VRING_DESC_F_WRITE`):**
     - Enforces power-of-two queue sizes in `8..=1024`, intrusive descriptor free-list allocation, chained buffer submission (`submit_chain`), device completion recording (`complete_chain`), and completion consumption/recycling (`pop_used`).
     - Strict **descriptor cycle & bounds guards** (`validate_chain` with a zero-allocation 1024-bit visited bitmap, out-of-bounds index rejection, chain-length cap, unknown/forged completion head rejection, and `addr + len` overflow checks) protecting against buggy or malicious hypervisors.
   - **Device Command Helpers:**
     - **VirtIO-Blk (§5.2):** `VirtioBlkReqHeader` (little-endian wire codec) and `VirtioBlkRequest::build_read` / `build_write` 3-descriptor chain builders (`[hdr RO, data RW/RO, status RW]`).
     - **VirtIO-Net (§5.1):** 12-byte `VirtioNetHdr` (little-endian wire codec) and `build_tx_chain` / `build_rx_chain` 2-descriptor builders.
     - **VirtIO-GPU 2D (§5.7):** `VirtioGpuCtrlHdr`, `VirtioGpuRect`, `VirtioGpuFormat`, `VirtioGpuResourceCreate2d` (40B), `VirtioGpuResourceFlush` (48B), and 2-descriptor controlq chain builders.
   - **Unit Test Suite (12 tests):**
     1. `test_mmio_header_magic_version_and_device_id_validation`
     2. `test_virtio_1_2_init_state_machine_full_lifecycle`
     3. `test_missing_version_1_feature_transitions_to_failed`
     4. `test_features_ok_rejection_transitions_to_failed`
     5. `test_split_virtqueue_size_bounds_validation`
     6. `test_split_virtqueue_chained_submit_complete_and_recycle_lifecycle`
     7. `test_split_virtqueue_backpressure_when_full`
     8. `test_split_virtqueue_rejects_descriptor_chain_cycle`
     9. `test_split_virtqueue_rejects_out_of_bounds_indices`
     10. `test_virtio_blk_read_write_request_framing`
     11. `test_virtio_net_header_and_tx_rx_framing`
     12. `test_virtio_gpu_2d_resource_create_and_flush_framing`

2. **`docs/handoff/ledger/2026-12-03-w38-l3-aarch64-virtio-mmio.md`** (this ledger).

## Verification

1. Standalone test suite (`-D warnings`):
```sh
rustc --edition=2021 --test -D warnings crates/sex-arch-aarch64/src/virtio_mmio.rs -o /tmp/w38_l3_test && /tmp/w38_l3_test
```
- **Compiler warnings:** `0` (`-D warnings` clean)
- **Tests:** `12 passed; 0 failed; 0 ignored`
- **Runtime:** `0.00s`

2. `#![no_std]` + `alloc` + `#![forbid(unsafe_code)]` submodule library build (`-D warnings`):
```sh
rustc --edition=2021 --crate-type=lib -D warnings /tmp/w38_l3_nostd_harness.rs -o /tmp/libw38_l3_nostd.rlib
```
- **Result:** Clean compile, `0` warnings, `0` errors.
