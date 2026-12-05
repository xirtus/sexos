# 2026-12-05 Intel GPU acceleration G1: copy engine (BCS0)

- crates/sex-gpu-intel/src/blit.rs: execlists submission, context image, 4-level GPU page table, fences, XY_COLOR_BLT fill and XY_FAST_COPY_BLT copy; host test crates/sex-gpu-intel/tests/blit.rs (simulated command streamer walks the page table) in scripts/kms_host_gate.sh.
- sex-pdx IntelScanout gains the engine area (`engine`, `engine_bytes`); INTEL_REGISTERS 0xd0000 -> 0x140000 (forcewake ack, PCODE mailbox).
- sexdisplay `intel::gpu_selftest` behind `intel::GPU_ACCEL` (off until the x17 receipt).
- Plan + provenance: docs/INTEL_GPU_ACCEL_PLAN_2026_12_05.md.
