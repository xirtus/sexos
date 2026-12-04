# GA104 GR raw command decoder

| R535 oracle | Physical observations | Missing for a GR submission |
| --- | --- | --- |
| [v6 NVK](../x17_r535_ventoy_v6/HARDWARE_RESULT_2026_12_02.md) | Verified 4 KiB VRAM copy and complete ordinary RM control windows. | Raw push, GPFIFO/USERD publication and EXEC correlation. |
| [v7r3 NVK](../x17_r535_ventoy_v7/HARDWARE_RESULT_A8966226_2026_12_03.md) | Verified 4 KiB copy. CPU-side GPFIFO entry changed from 36 to 116 bytes on CHID 24. Nouveau's raw ring snapshot and NVK's method-dump text were captured separately. | Raw producer push bytes joined to copied EXEC descriptors and GPFIFO. GP_GET observations and ring words do not establish the physical engine. |
| [v8 NVK promotion receipt](https://github.com/xirtus/sexos/blob/663a3f65f9108e70c6bb87ad58b71dccb27de410/docs/handoff/data/x17_r535_ventoy_v8/HARDWARE_RESULT_933018FB_2026_12_03.md) | Complete successful golden promotion with nine entries and three reserved-PDE controls. The two armed workloads were no-copy controls. | Allocation-chain join for a unique golden VAS root. No workload dispatched a shader or drew pixels. |

`compute_owned.rs` prepares coherent pages for the program, root/input, QMD,
scratch, output, push, fence and ring. The planned shader reads the first
root descriptor and writes `input.wrapping_add(1)` through the second.
`graphics_offscreen.rs` reserves and maps the private 4×4 VRAM target in the
ordinary GR channel and stages a C797 NO_OPERATION/semaphore packet. The
existing packet does not supply render-target state, shaders or a draw.

## Decode one raw chunk

Run these commands from the repository root.

```sh
python3 docs/handoff/data/x17_r535_ventoy_gr/decode_commands.py push push.bin
python3 docs/handoff/data/x17_r535_ventoy_gr/decode_commands.py qmd qmd.bin
```

The push input is one little-endian command chunk from the producer, capped
at 256 KiB. The decoder uses C56F NOP, INC, NON_INC, IMMEDIATE and ONE_INC from
[`clc56f.h`](../../../../crates/sex-satin/nvidia-classes/clc56f.h).
An unsupported header or malformed packet leaves a byte offset and the full
raw hex/SHA-256 in the receipt, with exit status 1. Do not resume decoding
after that offset by guessing the payload length. The QMD input is exactly
256 bytes. C7C0 QMD v03.00 fields and eight constant-buffer slots come from
[`clc7c0qmd.h`](../../../../crates/sex-satin/nvidia-classes/clc7c0qmd.h).
An unknown version reports its raw bytes and exits 1. A complete decode
confirms framing or layout support only. The method address and subchannel
must be identified against the actual bound object before assigning a C7C0
or C797 method name.

## Bounded kernel EXEC recorder

`nouveau-exec-v1.patch` instruments the pinned Nouveau v6.13.8 EXEC path.
It records the channel and push count at ioctl entry, the kernel-copied push
descriptors after `nouveau_exec_ucopy`, the `nouveau_exec_job_submit` result,
the ioctl return, and the scheduler's asynchronous run bracket. Monotonic
timestamps and an ioctl sequence carried by the job join those events. The
existing v7 ring hooks provide the publication evidence. The EXEC hook reads
no user data beyond Nouveau's existing copy and uses the original ioctl
return path. An inactive capture performs no descriptor walk and requires
no NVK interposer. [Pinned Nouveau EXEC source](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/nouveau/nouveau_exec.c)

On a **copy** of the pinned Artix tree, retain the v5/v6/v7r3 patches and
check the additional patch before a matching module rebuild.

```sh
python3 docs/handoff/data/x17_r535_ventoy_gr/apply_exec_capture.py /path/to/copied-linux
python3 docs/handoff/data/x17_r535_ventoy_gr/apply_exec_capture.py /path/to/copied-linux --apply
```

The checker pins the exact EXEC C/header preimages and requires the existing
v7 init and teardown anchors. It was verified against public v6.13.8 files
with the repository's v5 and v7 lifecycle changes applied. The complete
Artix Nouveau module build, NVK enumeration check and physical receipts
are pending.

For a future capture build, opt in with `nouveau.r535_exec_capture=1` and
`nouveau.r535_gpfifo_capture=1`. Arm both root-only debugfs files with
`1` immediately before the same bounded workload, with the prior queue
idle and no `LD_PRELOAD` interposer. Wait for workload fence and readback
before freezing both with `0` and exporting their raw binary snapshots.

| Recorder | Arm/freeze | Snapshot |
| --- | --- | --- |
| EXEC | `nouveau_r535_exec_arm_v1` | `nouveau_r535_exec_v1` |
| GPFIFO/USERD | `nouveau_r535_gpfifo_arm_v7` | `nouveau_r535_gpfifo_v7` |

EXEC retains up to 1,024 fixed 48-byte records per epoch (48 KiB plus
header), with exact attempted and dropped event counts and no per-job
capture allocation. Freezing stops new ioctl admission, and already tagged
callbacks can finish in the same capture. A rearm starts a new epoch and
excludes late callbacks from the previous epoch. Use a fresh snapshot if
the decoder reports a pending callback. Export the same-phase logs, binaries,
probe output and SHA-256 manifest together.

```sh
python3 docs/handoff/data/x17_r535_ventoy_gr/extract_exec.py exec.bin --ring ring.bin
python3 -m unittest discover -s docs/handoff/data/x17_r535_ventoy_gr -p 'test_*.py'
```

The extractor preserves signed ioctl and submit results and rejects capture
loss, incomplete jobs, and missing or ambiguous ring matches. It joins each
successful job's descriptors by runlist, CHID, byte length, VA and no-prefetch
order within its run bracket. Unmatched ring records may be kernel fences or
other work. Ring and EXEC epoch counters are independent. This join still
needs the producer's raw command bytes and workload receipt, and gives no
physical engine or successful shader claim by itself.

## Byte-level C7C0 dispatch join

After the paired compute phase runner exports its raw snapshots, recheck
the captures offline. The verifier checks the three binary files against
the runner's `raw.sha256` and derives the producer, EXEC, and GPFIFO join
from those bytes. A matching manifest detects file changes. Preserve the
manifest with independent phase provenance to establish its origin.

```sh
python3 verify_compute_capture.py /path/to/no-dispatch-phase --expect control
python3 verify_compute_capture.py /path/to/dispatch-phase --expect dispatch
```

The verifier tracks the compute subchannel's C7C0 `SET_OBJECT` across
pushes on the same CHID. For one direct dispatch it resolves the
`SEND_PCAS_A` address, requires the NVK invalidate/copy/schedule method
in the same push, and matches the 256-byte QMD to its SM86 program entry
and root constant-buffer bytes. It compares grid, thread, register,
barrier, and shared/scratch fields with the pinned workload and Mesa
metadata. It rejects queue or dependent launch bits, C7C0 QMD
virtualization or MME methods, overlapping selected GEM byte ranges,
and later captured bytes that overlap those ranges. The resulting JSON
records raw input and resource hashes, the exact method byte offsets,
and their kernel EXEC and GPFIFO record identifiers.

This covers the bounded direct-dispatch command evidence only. It still
requires the phase workload's independently verified input, output and
fence evidence, fault-free hardware receipts, and RM object and mapping
authority. QMD/root bytes and GEM mappings here come from producer-time
uploads and accepted VM_BIND records. The kernel publication bracket has
no matching GEM map or producer timestamp. The joined evidence cannot
attest GPU fetch, uncaptured writes, or shader execution. [Pinned NVK direct
dispatch](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_cmd_dispatch.c)
and [NAK QMD encoding](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/compiler/nak/qmd.rs).

VM_BIND replay stops after one million accumulated interval scans, so a
bounded but pathological producer file cannot force quadratic analysis.

## Paired C7C0 control and dispatch witness

For a future physical R535 capture, run `nvk_producer/run_phase.sh` twice
with one `--no-dispatch` control and one 1×1×1 dispatch. Use the same
booted kernel, Nouveau module, GSP image, Mesa ICD and `compute_add_one`
binary/SPIR-V. Set `NVK_ORACLE_WORKLOAD=compute` and provide
`NVK_ORACLE_SHADER_PATH`, `NVK_ORACLE_ICD_PATH`,
`NVK_ORACLE_MANIFEST_PATH`, `NVK_ORACLE_MODULE_PATH`, and
`NVK_ORACLE_GSP_PATH` for both phases. The runner records SHA-256 for each
supplied file and refuses a compute phase missing one. The verifier only
compares those file hashes and `uname -a`; it cannot establish that the
running kernel binary or loaded module/GSP bytes match those files. Keep
the boot-image identity and load receipts separately. Preserve the original
phase directories; do not re-run into either path.

Then, from this directory, run:

```sh
python3 verify_compute_pair.py /absolute/path/no-dispatch /absolute/path/dispatch \
  > /absolute/path/compute-pair.json
```

The verifier requires both producer → copied EXEC → GPFIFO joins with zero
record loss, an exact C7C0 control with no PCAS schedule, and exactly one
direct C7C0 dispatch. It matches the committed SPIR-V bytes, supplied-file
hashes and `uname` strings and checks every byte of the deterministic
4 KiB initial and readback buffers: the control preserves the sentinel;
the dispatch changes only the output word from `0xdecafbad` to
`0xa5a55a5a`. This is stronger
than the process exit or a lone fence. The expanded pinned Mesa producer
adds read-only SSBO descriptor, C7C0 root set-0, two buffer-copy endpoint,
successful buffer-memory bind and 4 KiB staging-unmap records. The pair
verifier requires the descriptor's raw VA/size, root set address, both
copy endpoints and their VM_BIND GEMs, the staging memory handle, and the
mapped bytes to agree with the workload's `readback.bin`. Rebuild the ICD
with this patch; older captures correctly fail the new witness gate.
`compute_add_one` itself remains unchanged and does not request buffer
device address. This still cannot attest a GPU write beyond the recorded
command and readback, loaded module/firmware bytes, internal GSP state, or
SexOS execution. Keep the raw files,
phase manifests, and Linux fault/IRQ receipts alongside the JSON.

## Byte-level C797 clear and triangle join

After the [paired workload](nvk_producer/workloads/offscreen_triangle.c)
and its phase runner finish, check both raw phase directories together.

```sh
python3 verify_graphics_capture.py /path/to/blue-control /path/to/red-draw
```

The verifier computes the three-stream join from the binary inputs and
the phase runner manifests. It requires the C797 class on graphics
subchannel zero, the blue clear in both phases, and one three-vertex
triangle macro in the draw phase. It matches each macro blob to the full
instruction RAM packet emitted after the producer captured that blob.
The replay also checks for later writes to those RAM words. The draw
must reference the captured GA104 vertex and fragment headers and
programs, with disjoint GEM byte ranges and no later captured overlap.
Both phases must cover the complete 512-byte Fermi8 GOB of the pinned
optimal-tiled 4×4 RGBA8 target, a render idle wait, and a same-channel
blocklinear-to-pitch copy
candidate targeting a separately mapped GEM object. A conflicting
explicit copy subchannel bind is rejected. NVK's copy class may already
be bound by Nouveau and absent from these pushes. The verifier
independently checks the pinned shader input artifacts and all 4 KiB
of host readback, including the bytes outside the 64-byte pixel range.

| Phase | RGBA pixel repeated 16 times | SHA-256 of all 64 pixels |
| --- | --- | --- |
| Blue control | `0000ffff` | `40ec232d5d5d799b4ef08c2459b1109491948123c89ebf704636d85aede601d6` |
| Red draw | `ff0000ff` | `fec0f57de0b19bc7dacb5b0fc3de7b56fc68dfdbeeebc8f9f4c506bf6e821c77` |

This comparison does not emulate MME or disassemble shader instructions.
It observes producer-time GEM bindings and a copy-family method stream.
The pinned nonsparse workload queries the Vulkan device address of the
same buffer used for the copy and binds and maps its backing at offset
zero. Its post-fence `readback-witness.bin` contains that address and
the exact 4 KiB CPU snapshot. The verifier joins it to the copy
destination and one unchanged synchronous producer VM_BIND for the
full page. The only permitted overlapping change is the exact terminal
UNMAP after the copy EXEC result. The pinned workload waits for its fence
and reads the page before freeing the allocation. The producer trace
does not independently timestamp that fence wait or CPU read. This
identifies the GEM from producer-time records. It does
not read the host mmap's native GEM handle or check kernel PTEs.
The paired verifier rejects reuse of either raw kernel snapshot across the
fresh arms. Establish capture provenance separately.
It does not identify the physical copy engine, prove raw VRAM padding
stability, or independently attest GPU execution, fence signaling, or
the integrity of the capture's origin. The fixtures are synthetic.
A physical capture still needs the workload, same-phase kernel records,
and qualified RM, fence, and fault receipts. [Pinned NVK clear and MME](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_cmd_clear.c)
· [NVK draw and target state](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_cmd_draw.c)
· [NVK image-to-buffer copy](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_cmd_copy.c)
· [NVK buffer binding and device address](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_buffer.c)
· [NVK host memory mapping](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_device_memory.c).

## Next physical capture gate

On the same x17 GA104M and pinned Nouveau 6.13.8, firmware 535.113.01, and
Mesa NVK 25.0.3, qualify two independent no-operation/workload comparisons.
Before boot, build the bounded recorder and demonstrate that the image
exports per-phase receipts in QEMU. At NVK submission, capture original
bytes, VA, length, BO mapping and workload sequence for each push chunk and
its referenced allocations. Trace the kernel's copied EXEC descriptor array
after `nouveau_exec_ucopy`, carry its sequence into job publication, and
join to v7r3's ring and USERD record using actual channel identity, order,
VA, byte length and flags. Include RM C56F/BIND/SCHEDULE/PROMOTE and class
allocation, object bindings, VAS root and mapping receipts from the same
epoch. Include ring index and raw words, USERD GET/PUT before and after,
doorbell token, return status, clean fault/IRQ state and exact fence values.
A successful Vulkan fence does not substitute for that join or for output
readback. Produce hashes, pinned build identities, and zero-loss counters
for each raw capture.

- **Compute:** use a no-dispatch control and one 1×1×1 integer dispatch with
  a nonzero dynamic input, for example `0xa5a55a59` yielding `0xa5a55a5a`.
  Retain SPIR-V and compiled machine bytes, header and entry VA, compiler
  metadata for registers, barriers, shared/local memory and thread layout.
  Capture all raw QMD bytes at the referenced VA, the actual constant-buffer
  contents and input/output addresses, scratch VA and bounds, C7C0 setup,
  PCAS and terminal semaphore methods, and initial/final output and fence.
  The older [compute plan](../../X17_GA104_R535_COMPUTE_PACKET_GATE_2026_12_03.md)
  uses a constant-output shader. The dynamic input establishes the input
  binding used in `compute_owned.rs` and tests the intended arithmetic.
- **Graphics:** use an explicit-clear control and the same pass with one
  fullscreen triangle, then copy both targets to host-visible readback.
  Capture the C797 binding and ordered render-target address/format/layout,
  pitch or tiling, viewport/scissor, shader header/code/entry points, draw,
  synchronization and terminal semaphore methods. Capture any readback CE
  copy separately. Preserve both complete 64-byte readbacks and verify every
  pixel against the clear and fragment colors respectively. See the
  [offscreen draw oracle plan](../../X17_GA104_FIRST_OFFSCREEN_DRAW_ORACLE_2026_12_03.md).

Compare the captured values to the SexOS encoders after preserving the
unnormalized originals. The separate opt-in SexOS execution gate needs
fresh channel ownership, mapping and backing receipts, exact output and
fence, and clean fault state. Timeout custody keeps all backing pinned until
verified retirement or reset.
