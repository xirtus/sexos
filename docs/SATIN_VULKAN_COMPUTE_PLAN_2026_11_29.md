# Satin: native Vulkan compute on the RTX 3070 Laptop (2026-11-29)

Thread "Build native Vulkan compute for the RTX 3070". Andreas (2026-11-29): native GPU
compute through Vulkan "seems like a path towards better software in the future". The
target is local AI on the x17 R1's **RTX 3070 Laptop (GA104, 8 GB GDDR6)**: llama.cpp's
Vulkan backend and anything else written against Vulkan compute, running natively on SexOS
with no Linux VM in the way. (A CUDA-in-a-Linux-VM path through Crossdress/Drag is a
separate workstream; the two do not share code below the PCI lease.)

Two new crates, both `no_std`, both host-tested on CI with no GPU:

| Name | Crate | What it is |
|---|---|---|
| **Satin** | `crates/sex-satin` | The Vulkan driver core: QMD launch descriptors, push buffers, the GPFIFO ring and fences, memory heaps, the root table. Later the `vk*` entry points. |
| **Bobbin** | `crates/sex-bobbin` | The shader compiler: SPIR-V compute to Ampere sm_86 machine code (bobbin: the spool a thread is wound on). |

It builds on the GSP-RM work of thread "Make the RTX 3070 driver world class"
(`crates/sex-gpu-nv`, `servers/sexgpu-nv`, #443/#449/#882/#895). That thread owns the
kernel lease, GSP boot and RM sessions; Satin never touches BAR0 or GSP.

## How it fits the design

Satin is a library inside the program that uses Vulkan, the way Mesa's NVK lives inside a
Linux program. What makes that safe on SexOS is the capability model, not a kernel driver:

```
 program (llama.cpp, Polyamour, Kaleidoscope WebGPU...)
   Satin (vk* API)  ──  Bobbin (SPIR-V -> sm_86, at vkCreateComputePipelines)
     │  writes push buffers + GPFIFO entries, rings the doorbell: no syscall per submit
     │  capabilities: GpuContext (channel + VA space), GpuMemory objects
 servers/sexgpu-nv (owns the GSP-RM session, one per GPU)
     │  RM objects over RPC: VA space, channel group, GPFIFO channel, compute class,
     │  memory allocations and GPU mappings; hands out windows + capabilities
 kernel: device lease (BAR0/BAR1 windows, IOMMU domain, syscall 90 lend), nothing else
```

- **A program gets a `GpuContext` capability** from sexgpu-nv: its own GPU virtual address
  space (`FERMI_VASPACE_A`), a channel group (`KEPLER_CHANNEL_GROUP_A`) with one
  `AMPERE_CHANNEL_GPFIFO_A` channel and `AMPERE_COMPUTE_B` bound, its USERD page, the
  `VOLTA_USERMODE_A` doorbell page and the work-submit token. GPU page tables isolate
  programs from each other, exactly as processes are isolated on Linux, but the authority
  is a revocable capability.
- **Memory is `GpuMemory` capabilities**: VRAM (`NV01_MEMORY_LOCAL_USER`), pinned system
  pages lent through the IOMMU (syscall 90), or VRAM seen through BAR1. They can be passed
  to another program (the dma-buf of SexOS: Polyamour renders, Silk composites), and
  revoking one unmaps it from every GPU VA space.
- **Satin sub-allocates** inside those objects in user space (`heap.rs`), so
  `vkAllocateMemory` is usually free of IPC.
- **Submission is user-mode**: GPFIFO entry, `GPPut` in USERD, doorbell write
  (`ring.rs`). The kernel and GSP are not on the submit path.
- **Faults and hangs** come back from GSP-RM as RM events to sexgpu-nv, which marks the
  context lost (`VK_ERROR_DEVICE_LOST`) and tears the channel down; other programs keep
  running.

## Satin root table (Bobbin's ABI)

Every dispatch binds constant buffer 0 to a 0x280-byte root table (`sex_bobbin::abi`):
`gl_NumWorkGroups` at 0x00, up to 128 bytes of push constants at 0x10, 32 storage-buffer
addresses (set 0) at 0x100, their sizes at 0x200. Descriptor sets become plain 64-bit
addresses (buffer device address style), so a descriptor update is a memory write and a
shader reads a buffer with one `LDG`. Multiple sets, uniform buffers, and bindless
descriptor heaps arrive with stage V4.

## What is in this PR (stage V1, no GPU needed)

- **Bobbin V1**: SPIR-V parser + builder; lowering of one compute entry point with
  storage buffers, push constants, the compute built-ins, 32-bit integer and float
  arithmetic, comparisons, FMA, and `if` blocks (predicated code; `if (...) return;`
  becomes an early `EXIT`); linear-scan register allocation; conservative scheduling
  (fixed-latency ops stall 15, S2R/LDG/STG use scoreboards); CUDA's tail (self-branch,
  NOPs to 128 bytes).
- **Encoding is checked three ways**: whole 128-bit words from CUDA-built kernels
  (`tests/encode.rs`), NVIDIA's own `nvdisasm` reading every kernel Bobbin emits in CI
  (`scripts/satin_oracle.py`; pip wheel `nvidia-cuda-nvdisasm`, run only as a test oracle,
  never shipped), and a simulated GA104 that decodes the bits and runs the kernels.
- **Satin V1**: QMD v03_00 builder, compute/host method encoding, inline uploads,
  `SEND_PCAS_A` launch, report-semaphore fences, GPFIFO entries, the user-mode ring, the
  heap allocator, the root table. Every QMD field, method offset and format is checked
  against NVIDIA's MIT class headers committed in `crates/sex-satin/nvidia-classes/`.
- **The simulated GPU** (`crates/sex-satin/tests/sim.rs`) runs vector add, saxpy and an
  integer kernel compiled from SPIR-V through Satin's real push buffers and GPFIFO ring,
  and checks every element against Rust. It already caught one encoder bug (the negate
  bit clobbering an immediate's sign bit).
- Gate: `scripts/satin_host_gate.sh` (in `build`, and alone in `satin.yml` for quick
  feedback on these paths).

## Stages

| Stage | What | Needs | Gate |
|---|---|---|---|
| **V1** | Bobbin straight-line + `if`; Satin QMD/push/ring/heap; simulated GPU | nothing | host + nvdisasm (this PR) |
| **V1.1** | Function inlining, local variables, `uint -> float`, `unpackHalf2x16`: Zebra's `dequant_q4k` bit-exact on the sim | nothing | host + nvdisasm + sim (Zebra fixture) |
| **V1.2** | Unsigned division/modulo (32 restoring steps, large-divisor fix-up, compiler predicates P4..P6), `MUFU.SIN`/`COS` (argument in revolutions), ISETP predicate accumulate: Zebra's `rope` within 1e-5 on the sim, both pair layouts | nothing | host + nvdisasm + sim (Zebra fixture) |
| **V2** | Structured loops (`OpLoopMerge`, real branches, BSSY/BSYNC reconvergence per loop, nested), predicates shared by live range, loop-aware register allocation, shared memory (`LDS`/`STS`), `barrier()` (`BAR.SYNC`), `subgroupAdd` (`SHFL.BFLY` butterfly), `exp`, `max`, `inversesqrt`, divide (`MUFU`, `FMNMX`): Zebra's `rms_norm`, `softmax`, `matvec_q4k` within 1e-6 relative on the sim, which now runs a workgroup in lockstep (barriers, warp shuffles, shared memory) | nothing | host + nvdisasm + sim (Zebra fixtures) |
| V2.1 | Nested `if`, `break`/`continue`, `OpPhi`/`OpSelect`, atomics (`ATOMG`, `ATOMS`), local-memory spills, more subgroup ops | nothing | host + nvdisasm + sim |
| V3 (done) | A real scheduler (Ampere latency table, dual issue, register reuse cache), copy propagation, constant folding, CSE, `IMAD.SHL`/`LEA`/`LOP3` folding | nothing | cycle-count comparisons against ptxas output for the same kernels |
| V3.1 (done) | Unrolling loops of 8 trips or fewer (constant variables folded, `buf[i + k]` sharing one address), loop-invariant hoisting, FFMA contraction (not for `precise`), IADD3 chains, CSE of predicated work and loads, dead-code removal, `HADD2.F32` half conversion, an `if`'s arms scheduled together, and a resident-warp floor (24) choosing how much of that to keep | V3 | against unrolled ptxas -O3: matvec issue 0.90x, latency 1.06x, loop 1.17x the instructions; dequant 0.93x issue; rms_norm, rope, softmax within 1.04x latency |
| V3.2 (done) | Buffer addresses from the constant bank (`IMAD.WIDE.U32 d, a, stride, c[0x0][base]`, no base registers), CSE after hoisting, constants kept outermost in sums, `LDG.E.128` from a known-zero-bits alignment proof (buffers 16-byte aligned), a differential tester of random shaders against a reference interpreter | V3.1 | matvec against unrolled ptxas -O3: 1.02x instructions, issue 0.80x, latency 0.99x, 47 vs 39 registers |
| V3.3 | Register pressure (rematerialise cheap hoisted values; matvec to 40 or fewer registers for 48 resident warps), induction-variable strength reduction, `LOP3`/`LEA`/`PRMT` folding, register reuse cache | V3.2 | same yardstick |
| V4 | Vulkan 1.2 compute API: `sex-vulkan` loader + Satin ICD (instance, physical device with limits/features, device, queues, memory, buffers, descriptor sets, pipelines with specialization constants, command buffers, fences, timeline semaphores, pipeline cache keyed by SPIR-V hash) | V2 | Vulkan CTS compute subset on the sim |
| V5 | llama.cpp's Vulkan needs: 16-bit storage + `shaderFloat16` (`HADD2`/`HFMA2`), int8 dot products (`IDP4A`), subgroups 32 wide (`SHFL`, `VOTE`, `REDUX`), `VK_KHR_cooperative_matrix` on the tensor cores (`HMMA.16816`), `VK_KHR_buffer_device_address` | V4 | llama.cpp's `test-backend-ops` on the sim (small shapes) |
| **H1** | First hardware dispatch: sexgpu-nv allocates VA space + channel + compute class for a program; vector add on the RTX 3070 | GSP running on the x17 (receipt from the NVIDIA thread) | `[satin.ready]`, then the vector add result, over the tether |
| H2 | The H1 path as `GpuContext`/`GpuMemory` capabilities; device-lost handling | H1 | two programs at once, one faulting |
| H3 | llama.cpp on the x17: a 7-8B Q4_K_M model in 8 GB VRAM, tokens/s logged and compared with the same model on Linux + NVIDIA's driver | V5 + H2 | benchmark receipt over the tether |
| M1 | Model loading straight from NVMe into VRAM (below) | H2 | load time vs bounce path |
| T1 | Tensor-core speed-selector unlock in Satin's GSP init: write the full-rate FP16/BF16/TF32 selectors during our own bring-up (no driver race — Satin owns init), so GeForce's half-rate cap is lifted. Clean-room from the register technique only; no third-party code or NVIDIA firmware in our tree. Pairs with HMMA kernels + an FP16/BF16 prefill path in Bobbin/Zebra; the unlock is worthless without them. Does nothing for Q4_K decode. | H1 (card alive) + HMMA in Bobbin | measured prefill GEMM before/after the selector write on the x17 | 

## NVMe straight into VRAM (M1)

Large models are mostly a copy from the Samsung NVMe to VRAM. Plan:

1. **BAR1 as the target.** With resizable BAR on (to check in the x17's firmware; GA104
   supports a full 8 GB BAR1), all of VRAM is CPU- and device-addressable; otherwise the
   256 MiB window is double-buffered. sexgpu-nv maps the destination `GpuMemory` into BAR1.
2. **The NVMe writes into BAR1 directly.** sexdrive builds PRP lists whose entries are BAR1
   bus addresses; the IOMMU lend (syscall 90) grants the NVMe's domain exactly that BAR1
   range for the transfer and takes it back after. NVMe reads are DMA *writes* from the
   SSD's view (posted writes), the P2P direction Intel root complexes handle best.
3. **Fallback**: pinned system-memory bounce buffers plus the GPU copy engine
   (`AMPERE_DMA_COPY_B`, 0xC7B5), overlapped, if P2P between the TGL-H root ports is slow
   or refused. Both paths behind one `load(file range -> GpuMemory)` call.
4. **Confirm on hardware**: whether P2P between the CPU's PEG root port (GPU) and the CPU's
   NVMe root port is routed by the TGL-H host bridge, and the throughput of each path
   (PCIe 4.0 x4 SSD, about 7 GB/s, is the ceiling).

## First consumers and what they need from Satin

Andreas (2026-11-29) pointed at several engines. Every one needs a Vulkan driver under it,
so Satin stays the foundation; the engines decide what V4/V5 must cover.

| Engine | Language, licence | GPU path | Fit |
|---|---|---|---|
| **Magnitude** (magnitudedev/magnitude, "Seismic" compute layer) | Rust engine, Apache-2.0 | CPU, Metal, CUDA, **Vulkan 1.3** (`ash`) | **First target**: Rust, Vulkan-native, and it streams MoE experts across VRAM, RAM and SSD (pairs with M1). Its runtime links the `glslang` and `spirv-tools` crates (C++) to build kernels; to check whether kernels can be built ahead of time instead. "2x faster than Ollama" is their own benchmark (per-chip kernel tuning + speculative decoding), unverified. |
| llama.cpp (via `llama-cpp-4` safe Rust bindings) | C/C++, MIT | Vulkan backend | Broad model coverage; still compiles llama.cpp's C++ (the open question below). |
| candle (Hugging Face) | Rust, MIT/Apache | CUDA, Metal; no Vulkan | Reference and CPU path, not the GPU engine. |
| mistral.rs | Rust (built on candle) | CUDA (FlashAttention, PagedAttention), Metal, CPU; no Vulkan | Strong serving features; GPU use on SexOS would need a candle Vulkan backend on Satin (a later option, not V-stage work). |
| Frink | Rust | Metal, CUDA (CUDA prefill 25-43x behind by its author) | Does not fit (no Vulkan). |

**Magnitude's Vulkan floor** (`inference/docs/compatibility.md`), which becomes Satin's V4/V5
checklist: Vulkan 1.3 device; buffer device address, the Vulkan memory model at device scope,
timeline semaphores, synchronization2, maintenance4, pipeline creation cache control; subgroup
size control with full subgroups (32 wide on NVIDIA); integer dot product; 8/16/64-bit integer
types; 8- and 16-bit storage; scalar block layout; extended subgroup types; subgroup basic,
vote, arithmetic, ballot, shuffle, shuffle-relative, clustered and quad ops in compute;
`VK_KHR_workgroup_memory_explicit_layout` (8-bit, 16-bit, scalar); `VK_EXT_memory_budget`;
fp32 RTE, signed zero, Inf/NaN preservation; 32 KiB shared memory, 1024 invocations per
workgroup, 65535 workgroups per axis, 128 bytes of push constants (Satin's root table already
reserves exactly 128); a compute queue with timestamps, a device-local heap and host-visible
coherent memory. On sm_86 the subgroup ops are `SHFL`, `VOTE`, `REDUX`, `MATCH`; integer dot
product is `IDP4A`/`IDP2A`; 64-bit integers lower to `IADD3.X`/`IMAD.WIDE` pairs.

## Reference sources and licences

- Mesa NVK and NAK (MIT): the design reference for the compiler and the driver. Not
  copied (and not reachable from the cloud container); field layouts re-derived and
  checked against NVIDIA's own tools.
- NVIDIA open-gpu-doc and open-gpu-kernel-modules class headers (MIT):
  `clc7c0qmd.h`, `clc7c0.h`, `clc56f.h`, `clc361.h`, committed unchanged with their notices.
- Khronos SPIR-V grammar (MIT-style).
- NVIDIA `nvdisasm` (CUDA toolkit EULA): CI test oracle only, downloaded per run, never
  shipped, linked or committed.

## Risks

- **Inline-uploaded QMDs.** Satin writes the QMD and root table with the compute class's
  inline-to-memory engine right before `SEND_PCAS_A`. If the launch can read a stale QMD on
  hardware, H1 switches to CPU writes into a host-visible upload ring (what NVK does) plus
  a `WAIT_FOR_IDLE`-free flush.
- **Instruction bits nvdisasm cannot judge**: a word can disassemble correctly and still
  carry a wrong cache or scope hint. The CUDA-word tests cover the common forms; H1 runs
  each opcode class once on the GPU.
- **Register count rounding** (`REGISTER_COUNT_V`): Satin rounds to 8 with a minimum of 16;
  to confirm against the GPU's occupancy at H1.
- **GSP-RM channel setup** is the NVIDIA thread's unproven ground: H1 waits for its first
  x17 receipt.

## Open question for Andreas

Magnitude (Rust) is the first engine target. For llama.cpp as the broad-coverage fallback:
llama.cpp is C++ (ggml is C). SexOS already runs C++ programs (`cpp`, the browser), but the
earlier rule kept C++ to the browser domain. H3 assumes llama.cpp runs as an ordinary
SexOS program in its own domain against Satin; the alternative is a Rust inference runner
that reuses llama.cpp's MIT compute shaders (GLSL -> SPIR-V) and reads GGUF itself.
