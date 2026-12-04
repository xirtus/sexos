# GA104 CUDA and local AI reference capture

The x17 Void reference is the proprietary NVIDIA **595.58.03** stack on the
RTX 3070 Laptop GA104 `10de:24dd`, SM 8.6. Its existing 4 KiB Vulkan copy
and empty-submit control established behavioral output and fence results.
Top-level ioctl traces did not distinguish the two submissions. Capture
one CUDA launch through the Driver API for a compute behavior baseline,
and use the existing **R535.113.01 + Nouveau 6.13.8 + Mesa NVK 25.0.3**
path when a byte-level reference matters. Match ABI, producer, operation,
channel role and shader metadata before comparing raw bytes. [Void and R535 receipts](X17_GA104_R535_DIFFERENTIAL_TRACE_PLAN_2026_12_01.md) · [Qualification roadmap](GA104_DRIVER_PARITY.md)

## Decisions the capture can support

| Boundary | Void 595 behavioral observation | Matched R535/NVK observation |
| --- | --- | --- |
| Memory and VA | Exact PCI identity, 512-byte allocation, returned GPU VA, buffer content before/after, driver event status | Complete correlated ALLOC/MAP/control replies, memory domain and page size, VAS root, VA-to-backing range, applicable PTE/PDE and TLB evidence |
| Channel | Public CUDA context/stream setup, its return status, first dispatch and teardown | Same-client C56F ALLOC, BIND, SCHEDULE, child PROMOTE_CTX and C7C0 ALLOC, with runlist, CHID, USERD and token |
| Dispatch | Offline sm_86 cubin identity, one `1×1×1` grid with a `128×1×1` block, completion status and exact buffer bytes | Compute subchannel and C7C0 setup, bounded pushbuffer/GPFIFO, raw QMD and relocations, referenced shader bytes, publication/barrier/PUT/doorbell and correlated GET |
| Completion | One stream event waited before readback; fence-only and transfer-only controls | Exact private semaphore address and initialized/terminal values, GET/PUT and completion order, output bytes; record IRQ evidence separately |
| Retirement | Context destroy result and kernel fault log | Stop, idle, FREE/ack, invalidate/unmap order and safe reuse boundary, or retained backing through verified GPU reset |

CUDA exposes the process VA and API event. These observations leave the
closed 595 class allocation choices, submit packets, firmware internals,
QMD layout, and hardware fence encoding opaque. Kernel tracing sees only
the hooks actually populated, including cases where userspace submits via
mapped USERD/doorbells. If those fields are required, instrument the
source-backed R535/NVK producer/EXEC/GPFIFO join. Keep raw lengths, status
and asynchronous fault records, and normalize only derived views. Use the
existing [R535 GR capture](data/x17_r535_ventoy_gr/README.md),
[child lifecycle offsets](X17_GA104_R535_CHILD_BIND_ORACLE_2026_12_03.md)
and [QMD alignment check](X17_GA104_QMD_NVK_ALIGNMENT_2026_12_03.md).

v302 proved nine-entry golden promotion and C797 initialization. v303
repeated that setup, staged and verified 132 VAS pages and received a
392-byte child C56F reply, then parked with zero CHRAM and retained
backing. Use the next fresh SexOS epoch for child BIND only, then a
separate epoch for SCHEDULE if BIND was clean. Continue with child
promotion, C7C0 allocation, PDB/GPFIFO GET and a shader-free private fence
before attempting add-one. Preserve firmware/VT-d faults and retain
backing on any uncertain stop or failure. [v302 receipt](X17_GA104_V302_GOLDEN_PROMOTION_2026_12_04.md) · [v303 receipt](X17_GA104_V303_CHILD_CHANNEL_2026_12_04.md)

## Void runbook

Prepare on a separate system with a pinned CUDA toolkit that supports
sm_86. Record its exact package/build, retain the compiler executable
hash, and keep PTX, cubin and disassembly together. The Void x17 needs
Python 3.11 or later and its existing versioned 595 libcuda. The probe
requires neither the toolkit nor CUDA runtime libraries on the laptop.

```sh
ptxas --version > ptxas-version.txt
ptxas -arch=sm_86 scripts/ga104_cuda_oracle.ptx -o ga104-add-one.cubin
nvdisasm ga104-add-one.cubin > ga104-add-one.sass
sha256sum scripts/ga104_cuda_oracle.{py,ptx} ga104-add-one.{cubin,sass}
```

Use the established off-device evidence volume. On an idle boot resolve
the full PCI BDF and actual versioned libcuda path. Start the cold test
before any NVIDIA CUDA/Vulkan clients or monitoring tool opens the GPU.
Record the loader state (including whether nvidia was already bound) and
print GPU UUID, VBIOS, subsystem ID, memory/SM count, power policy and
module/firmware information after the cold phase. Capture the exact
NVIDIA module binary and license, matching libcuda and any loaded
dependent library hashes, kernel build/config/cmdline, GSP firmware
hash (decompressed alongside packaged hash when possible), PCI resource
and IOMMU configuration, BIOS/MUX, AC/cooling/display routing, boot ID,
workload build hashes, and trace source/revision in the outer manifest.
If a value is unavailable, record the source queried and reason. Avoid a
cold-power claim without known GPU reset or power provenance.

```sh
# BDF, LIBCUDA and EVIDENCE are the verified device, file and output root.
timeout --kill-after=5s 60s python3 scripts/ga104_cuda_oracle.py run \
  --bdf "$BDF" --libcuda "$LIBCUDA" --cubin ga104-add-one.cubin \
  --mode cold --out "$EVIDENCE/cold"
python3 scripts/ga104_cuda_oracle.py verify "$EVIDENCE/cold"

timeout --kill-after=5s 120s python3 scripts/ga104_cuda_oracle.py run \
  --bdf "$BDF" --libcuda "$LIBCUDA" --cubin ga104-add-one.cubin \
  --mode warm --warmups 2 --repeats 5 --out "$EVIDENCE/warm"
python3 scripts/ga104_cuda_oracle.py verify "$EVIDENCE/warm"
```

The cold batch starts with dispatch, then runs fence-only and copy-only
controls. Warm batches start with controls and warm the stack before samples.
Every case opens a fresh context. These timings include warm driver state
with fresh contexts. Capture sustained throughput separately in one
long-lived context with preallocated buffers. The first measured dispatch
event follows launch on a nonblocking stream. A setup context sync orders
the upload before launch. The copy control preserves the original bytes,
including `ffffffff`, while the dispatch control changes that word to zero.
The empty-stream event can complete in software on a given driver. The
capsule verifier checks case order, event ordering, hashes and full buffer
bytes. It cannot certify provenance or measure kernel-side trace loss.
Timeout or CUDA error preserves the prefix and stops the batch. Preserve
that capsule with faults and the external command exit code before a
verified recovery. [CUDA execution API](https://docs.nvidia.com/cuda/archive/12.2.2/cuda-driver-api/group__CUDA__EXEC.html) · [CUDA event API](https://docs.nvidia.com/cuda/archive/13.0.3/cuda-driver-api/group__CUDA__EVENT.html)

## Per-boot capture and recovery

1. Make the first Void boot trace-off. Repeat with trace-on under the same
   boot and power conditions as a separate boot cohort. Use a tracefs
   instance, monotonic clock and fixed per-CPU buffers. Filter to the tested
   process, device and named stage boundaries as hooks allow. Include
   kernel workqueues/IRQ events when the process filter would drop the
   matching completion. The harness accepts `--trace-marker
   /sys/kernel/tracing/instances/<instance>/trace_marker`. Preserve PID and
   boot ID with the marker stream. Avoid per-record console printing and
   broad MMIO tracing. Export the bounded raw snapshot after teardown.
2. Capture baseline/final per-CPU trace statistics and application/recorder
   sequence counts, ring overrun, dropped and truncated records, available
   hooks and trace configuration. Save kernel logs from before and after,
   including NVRM Xid, GSP/fault and VT-d messages. Hash all raw files and
   the harness capsule in the outer manifest. Require zero loss in any
   window used for field ordering or negative evidence, and use a narrower
   filter/larger ring if a previous window overflowed. Keep unavailable
   hooks distinct from events observed absent. Publish trace-off and
   trace-on receipt differences, since tracing can perturb first-use time.
3. Collect matched R535 windows on the established external Linux boot. Use
   the committed NVK `compute_add_one` SPIR-V and its deterministic 4 KiB
   payload for both no-dispatch and single-dispatch phases. Run
   `nvk_producer/run_phase.sh` and validate with `verify_compute_pair.py`.
   The NVK and CUDA fixtures use different binaries and payloads. Compare
   allocation, dispatch and completion semantics across them. Capture
   creation before first C56F through the exact fence after dispatch in one
   window when buffer capacity permits. Reduce repetitions before dropping
   stage boundaries. Preserve raw records and extraction revision.
4. Treat post-BIND, post-SCHEDULE, post-GPFIFO-before-doorbell, and
   post-first-fence as separate fault/recovery cut points on fresh epochs
   where the instrumentation supports stopping at that stage. Snapshot
   channel/VM/fault state before reset. Require recorded loss-free quiescence
   with retirement acks or verified reset, epoch increment and stale-handle
   rejection before reusing backing. For a fault, preserve trace and BDF
   binding, capture reset cause/method and resulting health, then rerun
   cold add-one. Process exit and a successful new context do not establish
   a physical reset. The implemented Void fixture never triggers a reset.

## Workload ladder after first dispatch

- **Tensor GEMM.** Pin cuBLASLt, compiler/cubin, SASS and a single algorithm
  for FP16 inputs with FP32 accumulation, alpha 1 and beta 0, row-major
  via explicit layouts. First use `M=N=K=128` with deterministic integer
  input patterns in `[-3,3]` so the FP32 results are exactly representable.
  Hash raw inputs and outputs and compare every result with an integer CPU
  reference. Use one disabled-Tensor or explicitly scalar implementation
  on the same arrays as a control. Establish the actual MMA instruction or
  hardware-counter result on a separate profiler run. Then qualify a pinned
  ragged size (e.g. 127×131×129) with algorithm and fallback logs. For
  throughput, add a pinned 2048³ aligned size, 10 warmups and 30 measured
  launches in a reused context. Record separate H2D/D2H, elapsed GPU event
  samples, clocks/power/temp, workspace and output validity. Save an explicit
  receipt if heuristic selection or profiling is unavailable on this SKU.
- **Small llama.cpp workload.** Stage one licensed sub-1B Q4_K_M GGUF
  that fits the actual 8 GB after scratch/KV, and pin model bytes, tokenizer,
  llama.cpp commit and flags, CUDA or Vulkan backend, build/runtime deps,
  prompt bytes and token IDs. Start at context 512 and batch 64 with 32
  generated tokens, greedy decoding and fixed seed. Keep backend logs,
  offloaded tensor/layer counts, peak VRAM and CPU-only control. Use a fixed
  teacher-forced token sequence to save logits for comparison with the CPU
  reference before measuring free-running token IDs. Predeclare numeric and
  top-token ranking tolerances for the pinned quant and kernels. Hash
  retained raw logits and report toleranced results separately. Record cold
  load/time to first token and steady prefill/decode tok/s after one warmup,
  plus power/temperature. Exclude timing if the run falls back unexpectedly.
  For comparative claims use paired same-GPU trace-off repetitions and the
  qualification roadmap’s uncertainty bounds.

The implemented slice is add-one plus its two controls. Tensor/LLM runs
require the pinned libraries, model and test configuration above. They
measure named reference workloads. A native Vulkan workload, a CUDA
source port, a cubin loader and unchanged Linux host binary compatibility
each need their own SexOS qualification.

## Host verification

```sh
python3 -m unittest discover -s scripts/tests -p test_ga104_cuda_oracle.py
```

The tests generate cold and warm capsules through a simulated CUDA
driver. They verify the launch ABI argument pointer, readback after fence,
wraparound, and rejection of rehashed wrong outputs or missing fence
records. PTX compilation, libcuda ABI with the live 595 driver, and the
physical GPU path require the x17 reference boot.
