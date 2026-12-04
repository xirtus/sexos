# x17 GA104 C797 clear readiness

The closest graphics gate is a fresh ordinary C797 allocation and no-op
fence. A shader-free offscreen clear still needs a layout-matched command
and readback reference. SexOS source reviewed at `780f12275`. The Linux
references are x17 GA104M `10de:24dd`, Nouveau 6.13.8, R535.113.01 and
NVK Mesa 25.0.3.

## What the captures establish

| Capture | Evidence and limit |
| --- | --- |
| [v6 R535 control and copy windows](X17_GA104_R535_CHILD_BIND_ORACLE_2026_12_03.md) | Both raw files contain three ordinary C797 function-103 request/reply pairs after the corresponding child PROMOTE_CTX and before C7C0. Each echoes the entire 32-byte RM body with zero parameters and zero outer, outer-private and RM status. This is allocation evidence. |
| [v7r3](data/x17_r535_ventoy_v7/HARDWARE_RESULT_A8966226_2026_12_03.md) | Physical 4 KiB copy and CPU-side GPFIFO/USERD observations. CHID 24, ring index 6 changes from 36 to 116 push bytes. No C797 clear/draw stream or direct raw producer-to-EXEC-to-ring join. |
| [v8 startup](https://github.com/xirtus/sexos/blob/663a3f65f9108e70c6bb87ad58b71dccb27de410/docs/handoff/data/x17_r535_ventoy_v8/HARDWARE_RESULT_933018FB_2026_12_03.md) | Exact 560-byte, nine-entry golden PROMOTE_CTX request/reply and three local-VRAM reserved-PDE controls. Two controls share the golden client/VAS handle and have different roots. No function-103 allocation chain in this capture ties the golden channel to a unique root. The workloads were no-copy controls. |

The v6 C797 records are at `0x2114/0x216c`, `0x4540/0x4598`, and
`0x5ac8/0x5b20` in each file. The respective `client / C56F parent /
C797 object` tuples are `c1d00003 / f1f00010 / beff003d`,
`c1d00006 / f1f00010 / beff003d`, and
`c1d00006 / f1f00018 / bf07003d`. The RM body starts 56 bytes into each
record. Retain runtime owner handles when applying the allocation shape.

## Signed legacy control, fresh control, and missing bytes

[Signed v174](X17_GA104_C797_CONTROL_V174_2026_12_03.md) stages a 40-byte
C797 SET_OBJECT, NO_OPERATION and flushed one-word REPORT_SEMAPHORE
control on the older boot-client/external-VAS path. Its physical fence
remains pending in the retained receipts. Its graphics publication
helper requires the boot-client route and external VAS.
[Signed v192](X17_GA104_FRESH_GRAPHICS_CONTROL_V192_2026_12_03.md)
stages the no-op fence for the fresh ordinary child in its retained VAS.
Its checks are host-only. A dedicated physical receipt must use the
pinned image and pass the v190 allocation gate after v186. The private 4 KiB target,
17-span staging and fence storage are separate library pieces.
[Graphics owner](../../crates/sex-gpu-nv/src/graphics_offscreen.rs)
· [Child routing and publication](../../crates/sex-gpu-nv/src/gr_channel_context.rs).

The offline clear represents slot/layer 0, one sample, uncompressed
4×4 RGBA8 (`0xd5`), pitch layout (`0x1000`), 128-byte stride and an
aligned target address. It specifies clip and clear rectangle, color
endpoint words and effective `CLEAR_SURFACE 0x19d0/0x3c`. That last
pair is the output of NVK's MME, whose load, start address, invocation
and arguments need capture. Missing are the actual ordered push bytes
from C797 binding and baseline state through color target setup, MME
and render wait, the synchronization that makes the target readable,
and proof that the target VA maps to the observed physical page. The
offline one-word semaphore tail is a comparison reference.
[SexOS clear-state comparison](../../crates/sex-gpu-nv/src/graphics_clear_state.rs)
· [NVIDIA C797 ABI](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/class/clc797.h)
· [Pinned NVK clear](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_cmd_clear.c).

The current NVK blue-clear producer/verifier uses an **optimal-tiled**
attachment, not that pitch-linear target: one Fermi8 64×8 GOB, target
width 16 dwords, array pitch 128 dwords and memory layout 0. The new
`TiledClearState` comparison decodes Mesa NIL's byte interleave for the
4×4 pixels and checks the 3584 bytes after the owned GOB stay zero, but it is
only an offline readback model. A C797 clear still needs the joined
initialization/MME/EXEC/ring sequence and a raw target-page witness after
an independent fence. The existing verifier's converted 4 KiB readback
does not prove the tiled page's unused bytes stayed zero.
[Mesa NIL Fermi8 byte layout](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/nil/copy.rs)
· [Existing tiled verifier](data/x17_r535_ventoy_gr/verify_graphics_capture.py).

## Smallest paired capture and physical gate

1. Capture no-clear and one opaque-blue clear on distinct fresh queues
   with the same zero-initialized target, initialization and readback
   path. Establish VK format/usage support and verify emitted layout,
   stride and page mapping before calling it the linear reference.
   Mesa 25.0.3 omits public linear color-attachment support. Its
   `vkCmdClearColorImage` transfer path uses an internal rendering
   view and can be checked for the required actual pitch-method stream.
   Keep the existing optimal-tiled blue-control/red-triangle pair as
   a separate, tiling-specific reference. Its 4 KiB copy witness does
   not establish linear target layout or raw tiled VRAM padding.
   [NVK format features](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_image.c)
   · [Linear color target source](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_cmd_draw.c)
   · [Existing paired verifier](data/x17_r535_ventoy_gr/README.md#byte-level-c797-clear-and-triangle-join).
2. Preserve the paired RM bodies, exact ordered producer chunks,
   MME instruction/start RAM and invocation bytes, copied EXEC
   descriptors and GPFIFO publication words for the same epoch.
   Join by client/channel/CHID, ordered descriptors, VA and byte
   length. Capture target format/pitch, BO/VA and PTE provenance,
   USERD and token, initial and final fence, full before/after target
   page and clean faults. Identify any readback copy separately.
   Require zero trace loss. On the linear target the 16-byte pixel
   rows at offsets 0, 128, 256 and 384 must stay zero in control and
   become `00 00 ff ff` per pixel in the clear. All padding and tail
   bytes stay zero. An unreadable physical page leaves that check open.
   For the existing tiled NVK workload, require a separately captured
   raw target page after the fence. Its four pixel rows occupy byte
   offsets `0x00`, `0x10`, `0x40`, and `0x50` within the 512-byte GOB;
   the 3584-byte page tail stays zero. Record unused GOB bytes without
   assuming that a hardware clear must preserve them. This requirement
   cannot be discharged by the converted copy destination.

The instrumented Mesa 25.0.3 capture now has an optional **raw target BO
witness**. Its source-pinned image-bind hook records the 4×4 RGBA8 target's
GPU VA, Nouveau GEM handle, memory offset and allocation size, then attempts
a read-only CPU `mmap` of that already allocated BO. A second read happens
at `vkFreeMemory`, after the pinned workload's successful
`vkWaitForFences` and full readback. It does not request a host-visible
memory type, set `NOUVEAU_GEM_DOMAIN_MAPPABLE`, or submit GPU commands.
The runner rejects a denied map and preserves the raw producer record with
the reason. On a successful pair, the verifier joins the raw BO to the
target's VM_BIND handle/offset, checks the four tiled pixel rows and compares
the 3584 bytes outside its GOB against the **pre-render** page. It does not
assume uninitialized VRAM started at zero. [Mesa image binding](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_image.c)
· [Mesa memory free](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_device_memory.c)
· [Nouveau BO map](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/winsys/nouveau_bo.c).

This remains **unbuilt against the x17 Linux source and untested on silicon**.
The original device-local allocation lacks NVK's `CAN_MAP` flag and
requests either VRAM or GART placement; the captured BO flags alone do not
prove its actual domain. Nouveau may reject CPU mapping; no raw witness
then exists. Even a read-only CPU mapping
can change host page tables or timing, so preserve a separate capture
without this hook and compare its producer/EXEC/ring bytes before treating
the mapped run as a command oracle. Keep exported raw pages local because
the pre-render page contains uninitialized owned GPU memory. Do not substitute the
converted copy destination for this witness.
3. After physical fresh golden and ordinary admission, qualify a
   correlated C797 ALLOC-only stage and a bounded C797 no-op fence
   on the same ownership path. A first clear then needs its own
   retained target/push/fence/ring mappings, an empty initial ring,
   one publication, ordered fence and full physical-page pixel/guard
   check with clean RM and VT-d observations. Retain backing on timeout
   or ambiguity until verified retirement or reset.

## Fresh C797 allocation checkpoint

Require the successful physical v186 PROMOTE_CTX-only receipt before
running the default-off `diagnostic-graphics-gr-fresh-c797` in a new
GPU epoch. This build repeats the fresh golden and ordinary sequence
through the post-promotion quiet wait. It sends one parameterless
function-103 C797 allocation on the retained scheduled and promoted
child, with the captured object handle `0xbeff003d`. The fresh reply
must echo the complete 32-byte RM body with zero status and parameters.
The C7C0 feature is compile-time exclusive with this checkpoint.

Join `[nvidia.graphics.fresh_c797] phase=c797_attempt` and
`phase=c797_reply` on the same client, channel and object. Require
`class=0xc797 status=0 params=0 body=32 echo=exact correlated=1` and the
terminal `c797=allocated quiet_ms=250 backing=retained submission=none`.
CHRAM fields record before and after observations. The C797 stage parks
on success or failure with the object, channel, VAS and backing retained.
It performs no token query, GPFIFO publication or channel doorbell.
The acknowledgment establishes object allocation. Physical execution
requires the separate no-op fence stage.

## Fresh C797 no-op fence draft

The default-off `diagnostic-graphics-gr-fresh-control` extends v190.
Require the physical v190 allocation-only pass before deploying this
draft, and use a separate verified GPU epoch. It retains the C797
object and its original fresh child client, VAS/root, GR0 route, CHID,
command DMA and USERD throughout the attempt. C7C0 and legacy graphics
control builds are mutually exclusive with this path.

The packet is the signed v174 encoder's exact ten dwords after address
relocation. It binds C797 on subchannel zero, issues `NO_OPERATION`,
and releases `0xc7970001` to the coherent fence page using one-word
`REPORT_SEMAPHORE` with flushes enabled. The retained command mappings
place push, fence and ring at `0x00605000`, `0x00606000` and `0x00607000`.
The one 8-byte ring entry in slot zero has words `0x00605000` and
`0x00002800` for the 40-byte push. The packet contains no shader, draw,
clear or scanout methods. [Signed v174 control](X17_GA104_C797_CONTROL_V174_2026_12_03.md)
· [Pinned NVK class binding](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_cmd_draw.c)
· [NVIDIA C797 methods](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/class/clc797.h).

The same-channel R535 token RPC must succeed. Separate serial records
identify the owner and before/after CHRAM and USERD. The request and
available reply RM bodies use bounded byte rows and SHA-256 digests.
After a received reply, record the immediate state and require a clean
250 ms RM/VT-d window before accepting a zero token or one equal to the
Nouveau PF route token `(runlist << 16) | CHID`. A conflicting token,
invalid post-RPC CHRAM or USERD, or a failed RM reply still goes through
that quiet window. A transport failure without a reply can park directly.
Require zero GET/PUT and enabled idle CHRAM before and after the RPC,
and a fresh idle/empty check before publication. The source and earlier
copy receipts qualify the PF token formula. A fresh C797 token and
execution receipt remain pending.
[Nouveau R535 FIFO token](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/nouveau/nvkm/engine/fifo/r535.c#L44-L48)
· [NVIDIA R535 PF GSP token](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/nvidia/src/kernel/gpu/fifo/arch/ampere/kernel_fifo_ga100.c#L171-L256)
· [x17 doorbell receipts](X17_GA104_DOORBELL_V100_2026_12_01.md).

Capture direct serial or the full Tether boot log. If retrieving records
from Spindle, use `hw all` or explicit filters for `nvidia.graphics.fresh_control`
and the prerequisite and fault records, then verify the complete sequence.
The ordinary `hw` hardware filter omits the graphics control tag.
[Spindle log filtering](../../apps/spindle/src/hw_command.rs).

The `[nvidia.graphics.fresh_control]` receipt must show `phase=control_attempt`
followed by one `phase=control_published` with `put=1`, then
`get=1 put=1 fence=0xc7970001 guard=0x513ba710`, enabled idle CHRAM and
a 250 ms clean completion interval. At each sample the polling loop
checks a deadline 1,000 ms after publication. The terminal is
`submission=control_fenced`. An attempt without a publication or stop
marker leaves publication uncertain. Stops before publication report
`submission=none` at the C797 stop site. A
publication-call error reports `submission=uncertain`. The completion
loop reports `submission=control_published` on a returned error. A
nested GuardClock stop can instead emit `[nvidia.compute.fresh_c56f]
stopped waiting_for_rm` with `pool=retained`, including after publication.
Use its preceding attempt and publication markers to interpret custody.
Every outcome parks with backing retained. The first matched hardware fence would
qualify this C797 no-op control. A render clear needs its own capture and
physical pixel receipt.

## HDMI is a separate scanout gate

A 4×4 offscreen result supplies render evidence. Visible output needs a
powered-sink inventory, a qualified SOR/head route, a separate exclusive
scanout-sized framebuffer with verified format and pitch, and the
C67D/C67E update and vblank receipts. A CPU-staged test pattern can first
isolate scanout from graphics. Confirm the intended pattern at the
physical HDMI port, then verify retirement and repeat after replug.
[HDMI readiness and powered-monitor capture](X17_GA104_HDMI_READINESS_2026_12_03.md).
