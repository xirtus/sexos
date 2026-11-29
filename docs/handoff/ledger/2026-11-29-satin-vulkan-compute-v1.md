# 2026-11-29: Satin + Bobbin V1, native Vulkan compute groundwork for the RTX 3070

Plan: `docs/SATIN_VULKAN_COMPUTE_PLAN_2026_11_29.md`. No kernel change, no ABI change.

- New `crates/sex-bobbin` (SPIR-V compute -> Ampere sm_86): `spirv.rs` (parser, builder),
  `lower.rs` (one entry point, storage buffers, push constants, built-ins, 32-bit int/float
  ALU, compares, FMA, `if` as predication, `if (..) return;` as `@P EXIT`; linear-scan
  registers; scoreboard scheduling), `sm86.rs` (128-bit encoder + nvdisasm-style text),
  `samples.rs` (vector add, saxpy, integer mix as SPIR-V). Root table ABI in `abi`.
- New `crates/sex-satin`: `qmd.rs` (QMD v03_00), `push.rs` (method headers, inline upload,
  `SEND_PCAS_A` dispatch, report semaphore, GPFIFO entry), `ring.rs` (user-mode GPFIFO,
  USERD GPPut/GPGet, doorbell, timeline fences), `heap.rs`, `root.rs`, `dispatch.rs`.
  NVIDIA MIT class headers in `crates/sex-satin/nvidia-classes/`.
- Tests: bobbin `encode` (CUDA words), `compile` (listings); satin `classes` (every field and
  method against NVIDIA's headers), `parts`, `sim` (simulated GA104 runs the sample kernels
  through real push buffers and the ring; checks results against Rust).
- Gate `scripts/satin_host_gate.sh` + `scripts/satin_oracle.py`: nvdisasm (pip
  `nvidia-cuda-nvdisasm`, CI-only oracle) must print exactly Bobbin's listing. In `build`
  (host job) and alone in `.github/workflows/satin.yml`.
- Fixed while testing: the negate bit (63) overwrote an immediate's sign bit; tail padding
  used stall 0 with yield set, which nvdisasm rejects.
- Not yet on hardware: H1 needs GSP-RM running on the x17 (NVIDIA thread's receipt).
