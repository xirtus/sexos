# x17 GA104 A → B → A retirement audit (Antigravity) — 2026-12-02

Host-only source audit of SexOS's graceful A → B → A replacement gate on branch `antigravity/ga104-retirement-audit` (branched from `codex/nvidia-copy-lab` @ `325ce2ec2`) against pinned **NVIDIA OpenRM `535.113.01`** and **Linux `v6.13` Nouveau**. No x17 deployment was performed and no Void v7 capture files were modified.

## Source-backed gaps identified

1. **Silent-zero `PFB_WPR2_ADDR_HI == 0` false positive (`crates/sex-gpu-nv/src/boot.rs:217-218, 241-245`):**
   - `boot::finish_driver_exit` checks `PFB_WPR2_ADDR_HI == 0` (matching Nouveau `r535.c:1892, 1902` and stricter than OpenRM `kernel_gsp_tu102.c:955-964`, which masks bits `31:4` per `dev_fb.h:37-38`), and rejects `u32::MAX`.
   - **Gap:** If BAR0 decode silently returns `0` after a link drop, `PFB_WPR2_ADDR_HI == 0` looks identical to a cleared WPR2, and `finish_driver_exit` skips `unload_wpr2` and returns `Ok(())`. Postflight must pair `PFB_WPR2_ADDR_HI == 0` with `PMC_BOOT_0 == expected_boot0` and `!GSP.riscv_active(m)` (`NV_PRISCV_RISCV_CPUCTL_ACTIVE == 0`, checked on boot in Nouveau `r535.c:1920`).

2. **Warm-boot `booter_unload` mailbox argument (`crates/sex-gpu-nv/src/boot.rs:266` vs. `244`):**
   - `finish_driver_exit` (`boot.rs:244`) passes `mailbox = 0xff` (`mbox0 = 0xff, mbox1 = 0xff`), matching both OpenRM `kernel_gsp_booter_tu102.c:138` and Nouveau `r535.c:2337`.
   - Warm-boot `boot.rs:266` passes `mailbox = 0`. OpenRM `kgspExecuteBooterUnloadIfNeeded_TU102` (`kernel_gsp_booter_tu102.c:138, 158`) always initializes `mailbox0 = mailbox1 = 0xFF` for non-suspend/non-GC6 unloads. Aligning warm-boot unload to `0xff` removes an unnecessary ABI divergence before A → B → A hardware tests.

3. **Uncertain `FreeReply::HeaderOnly` silently accepted in `close_device_and_unload` (`crates/sex-gpu-nv/src/rm.rs:218-225, 348-369`):**
   - `close_device_and_unload` calls `self.free(...)`, which discards `FreeReply::HeaderOnly` vs. `FreeReply::Object`. Under `X17_GA104_RETIREMENT_2026_12_01.md`, uncertain FREE replies must quarantine the generation rather than admit pool reuse.

4. **Framebuffer flush-page pointer (`0x100c10`/`0x100c40`) survives GSP unload (`crates/sex-gpu-nv/src/flush_page.rs:9-10, 43-58`):**
   - Neither OpenRM `kgspUnloadRm_IMPL` (`kernel_gsp.c:2547-2622`) nor Nouveau `r535_gsp_fini` (`r535.c:2334-2389`) clears `NV_PFB_FBHUB_PCIE_FLUSH_SYSMEM_ADDR_{LO,HI}` during GSP unload.
   - A qualified reset postflight for A → B → A must explicitly verify `(low, high) == (0, 0)` (or keep Generation A's flush page quarantined) before allowing Generation B to reuse the fixed 64 MiB DMA pool.

5. **Unified host-only admission state machine & failure-injection coverage (`X17_GA104_RETIREMENT_2026_12_01.md` acceptance gate):**
   - Added `#![no_std]` `crates/sex-gpu-nv/src/retirement_gate.rs` and host-only tests `crates/sex-gpu-nv/tests/retirement_gate.rs` exercising consecutive A → B → A epochs with distinct generation fences/nonces plus every required injected failure: failed STOP, missing/cross-generation fence, unexpected GSP event, uncertain `HeaderOnly` FREE (channel, `0x82` memlist, client), silent-zero `PMC_BOOT_0 == 0` WPR2 false positive, active GSP RISC-V after unload, uncertain IOTLB invalidation, reset timeout, and stale non-zero flush-page pointer after reset.
