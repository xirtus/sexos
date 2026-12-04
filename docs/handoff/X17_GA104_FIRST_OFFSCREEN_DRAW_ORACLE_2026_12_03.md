# First GA104 offscreen draw: missing R535 command evidence

The accepted x17 v7r3 R535/NVK trace proves a 4 KiB copy and a copy-specific
GPFIFO length change. It contains no `0xc797` draw method stream, shader,
render-target state, or direct producer-to-`DRM_NOUVEAU_EXEC` join. The current
SexOS `graphics_probe` prepares only an `AMPERE_B` SET_OBJECT, NO_OPERATION,
and semaphore packet. The opt-in child GR diagnostic allocates/promotes the
channel and C7C0 object but publishes no GPFIFO entry. Neither is evidence
for a 3D draw, so a draw packet must not be inferred from the copy capture.

## One scoped Void R535/NVK capture

Use the same x17 GA104M, pinned Nouveau 6.13.8 Artix/R535 535.113.01 firmware,
and NVK Mesa 25.0.3 identities as v7r3. Keep the existing bounded GPFIFO
recorder and `NVK_DEBUG=push_dump`; do not use the v7r2 `LD_PRELOAD` EXEC
interposer, which caused `vkEnumeratePhysicalDevices` to fail before EXEC.
Instrument the pinned kernel's `nouveau_exec_ioctl_exec` **after**
`nouveau_exec_ucopy(&args, req)` succeeds and **before** `nouveau_exec(&args)`:
copy the exact `req->channel`, `req->push_count`, each
`args.push.s[i].{va,va_len,flags}`, wait/signal counts, a monotonic timestamp,
and a per-ioctl sequence into a bounded private ring. Record the ioctl return
and any lost/truncated records. This hook sees the kernel's copied descriptor
array without changing the userspace loader. Record the corresponding channel
and sequence again at `nouveau_exec_job_submit` to distinguish queueing from
publication. Preserve v7r3's GPFIFO record fields: CHID, runlist, token,
ring index, entry low/high, decoded push VA and **byte** length, and USERD
GP_GET/GP_PUT before/after.

At NVK's `nvk_cmd_buffer_dump` or immediately before its queue submission,
add a **bounded raw** dump of every direct/indirect push chunk used by these
two phases: GPU VA, byte length, raw dwords in order, chunk SHA-256, subchannel
and class-object association where known, and an explicit loss counter. The
existing human-readable `push_dump` can accompany it but is not a substitute
for raw bytes. Keep shader binaries/SPIR-V, image format/tiling and resource
mapping metadata with hashes; a GPU VA by itself does not identify its BO or
its lifetime. A narrow kernel BO/VA lookup or NVK mapping receipt should tie
the push, color target and shader heaps to their pinned allocations.

Run two separate bounded phases, each from a fresh queue/command buffer:

1. **Control:** 4×4 `R8G8B8A8_UNORM` offscreen target, explicit known clear,
   same graphics pipeline and render pass or dynamic-rendering setup, then
   copy the target to host-visible readback. Omit `vkCmdDraw`.
2. **Draw:** same setup and clear, then one fullscreen triangle generated from
   `gl_VertexIndex` with fragment output a fixed opaque color, then the same
   copy to readback. Record the exact three vertices, SPIR-V hashes, viewport,
   scissor, target layout transitions, and shader output color. The expected
   64 readback bytes must be computed from the test assets and compared in
   full, not inferred from a fence alone.

Both phases must return Vulkan success, signal a bounded fence, report zero
trace loss, and export full 64-byte readback plus a digest. The control must
match its clear color and the draw must match the fragment color on all 16
pixels. Reject an all-zero draw delta, a timeout, a partial color match, or
an EXEC/GPFIFO trace with unresolved producer join.

## Offline C797 clear reference

`sex_gpu_nv::graphics_clear_state::ClearState` records the documented method
values for a deliberately narrow comparison case: uncompressed, single-sample
linear RGBA8, slot 0, layer 0, with a 128-byte row pitch and one page-aligned
target. Compare it only against captures whose resource metadata establishes
that same layout. The four 16-byte pixel rows begin at byte offsets 0, 128,
256, and 384 within the target page. The verifier compares every pixel with
the selected nonzero endpoint color and produces the packed 64-byte result.

The exact fenced comparison accepts an initially zero or distinct sentinel
fence, requires the nonzero completion token, and rejects changes to any
zero-staged row padding or page-tail byte. The pixel-only packing helper
remains separate. A physical target page readback and its initial state are
still required before this offline comparison can support a hardware claim.

The C797 header defines the register fields. Mesa's linear attachment path
establishes the pitch units and alignment, its NIL table establishes the
color format, and its clear MME emits the decoded `CLEAR_SURFACE` payload.
Capture the macro invocation and correlate its software-decoded output
before drawing conclusions from that method. The reference supplies method
values for offline comparison and leaves submission to the hardware gate
below. [Mesa 25.0.3 color target setup](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_cmd_draw.c),
[Mesa 25.0.3 NIL format table](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/nil/nil_formats.csv),
[Mesa 25.0.3 clear MME](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_cmd_clear.c).

## Join and handoff gate

For each phase, join NVK raw push chunks to copied EXEC descriptors by
`channel + push VA + byte length + ordered submission sequence`; then join
the descriptor to the kernel GPFIFO record by actual channel/CHID and
encoded VA/byte length. Use timestamps only to disambiguate, not as the sole
join key. Decode method headers and identify the C797 SET_OBJECT, graphics
state, shader launch, draw, and semaphore ordering, along with any CE copy
used solely for readback. Preserve the raw binary and exact tool/module/ISO
hashes on Ventoy with verified manifests. A decoded `NVC1B5_LAUNCH_DMA`
name is a method-family label, not proof of the allocated object class.

Only after golden promotion, C797 init, child admission, and this lossless
draw oracle are independently established should SexOS stage a first offscreen
draw. Its own opt-in hardware gate needs fresh GR epoch, private framebuffer,
shader/push/fence DMA, verified VA mappings, a bounded fence, full pixel
readback, zero VT-d/GSP faults, and retention of every mapping after timeout
until verified channel retirement or device reset. HDMI remains separate.

Source references: [v7r3 x17 result](data/x17_r535_ventoy_v7/HARDWARE_RESULT_A8966226_2026_12_03.md),
[Nouveau v6.13 EXEC ioctl and copied pushes](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nouveau_exec.c),
[Nouveau EXEC UAPI](https://github.com/torvalds/linux/blob/v6.13/include/uapi/drm/nouveau_drm.h),
[NVK Mesa 25.0.3 command dump](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_cmd_buffer.c),
[NVK Mesa 25.0.3 queue](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_queue.c),
[NVIDIA R535 C797 methods](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/class/clc797.h).

## Mesa 25.0.3 host MME fixture after the v312 C797 fence

The v312 native receipt established C797 command execution with
`GP_GET=GP_PUT=1` and fence `0xc7970001`. That push bound the class and
released the semaphore after a no-op. The next offscreen control requires a
separate fence and target-page write in a fresh channel epoch.

The [graphics MME fixture](data/x17_r535_ventoy_gr/nvk_producer/graphics_mme.json)
was generated from the unmodified Mesa 25.0.3 release archive, SHA-256
`5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b`.
The generator runs the upstream NVK CLEAR and DRAW builders and TU104
encoder and simulator on the host with class C797. CLEAR produces 45
instruction dwords and DRAW produces 153. The graphics capture verifier
now requires the recorded upload and final instruction RAM to match
those source-derived dwords. It rejects coordinated changes to both the
upload and its metadata.

| Phase | Macro invocation (hex dwords) | Relevant simulated method writes (hex offset/value) |
| --- | --- | --- |
| Clear in both phases | `a0020e04 0000003c 00000001` | `19d0/0000003c` |
| Draw phase only | `a0050e14 00000000 00000003 00000001 00000000 00000000` | `1618/00000004`, `0d74/00000000`, `0d78/00000003`, `1614/00000000` |

The simulation assumes zero view mask and zero relevant root CB0 shadow
values, plus triangle topology for DRAW. The fixture includes the
additional base-vertex and vertex-ID writes. The capture verifier checks
the required topology and view mask at invocation. The simulator output
and exact instruction words qualify this narrow macro comparison on the
host. [NVK clear and draw builders](https://gitlab.freedesktop.org/mesa/mesa/-/tree/mesa-25.0.3/src/nouveau/vulkan)
· [Mesa TU104 MME encoder and simulator](https://gitlab.freedesktop.org/mesa/mesa/-/tree/mesa-25.0.3/src/nouveau/mme).

The remaining evidence for a native submission is the complete ordered
C797 initialization in its fresh R535 context, including non-macro
raster and render state, the MME load and start table, and the ordered
render wait and visibility path. DRAW also needs the actual NAK SM86
vertex and fragment header and code images, mapped upload offsets and
program registers, root CB0 and shader linkage. Neither phase has a
native association between those commands and the retained framebuffer,
push, fence and GPFIFO pages in the admitted VAS. The existing capture
verifier can check a matching Linux NVK producer/EXEC/ring trace when
those files are available.

For each native phase require one bounded publication, exact separate
fence transition, `GP_GET=GP_PUT=1`, idle channel and zero new RM or VT-d
faults. Join the target VA to its private page in that epoch. For the
tiled target, compare all 64 packed RGBA bytes against sixteen
`00 00 ff ff` pixels for clear and sixteen `ff 00 00 ff` pixels for draw.
Check the 3584 bytes outside the owned GOB against the staged page and
the full independent readback page guard if a CE copy is used. Keep all
VRAM, DMA, PTEs and channel leases on timeout, fault or uncertain
publication until verified retirement or reset. No native render push
or deployment accompanies this fixture.
