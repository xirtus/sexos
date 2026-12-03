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
