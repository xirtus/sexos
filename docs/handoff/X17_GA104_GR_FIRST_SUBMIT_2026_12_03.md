# GA104 first offscreen graphics submission

This branch adds `graphics_probe::GraphicsFencePacket`, a host-tested, `no_std` R535 AMPERE_B (`0xc797`) packet builder. It emits a class bind on subchannel 0, one 3D no-op, and a one-word semaphore release. It validates the R535 device class list and disjoint mapped push/fence VA ranges, and returns the exact 8-byte GPFIFO entry. It does not allocate a channel, submit to hardware, draw a triangle, or implement Vulkan.

The default-off `diagnostic-gr-preflight` server feature boots a fresh GA104/R535 GPU session, verifies the PCI lease, GSP identity and clean VT-d counters, checks the `0xc56f` and `0xc797` class list, and queries GR0 from the live R535 FIFO device table. It validates and logs that runlist's channel RAM and PBDMA geometry. It also queries `NV2080_CTRL_CMD_INTERNAL_STATIC_KGR_GET_CONTEXT_BUFFERS_INFO` (`0x20800a32`) and decodes the nine context requirements Nouveau uses for GR0. It then parks without allocating a channel or touching GPFIFO, USERD, or a doorbell. The route and context sizes are capability receipts, not submission receipts. No x17 run has occurred on this branch.

## GR context prerequisite found in Nouveau R535

Nouveau v6.13 [`engine/gr/r535.c`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/gr/r535.c) does more than allocate C56F and C797. Its `r535_gr_oneinit` creates a golden GR channel, queries the KGR context buffer table, allocates and maps eight buffers (plus an unrestricted privilege-map duplicate), calls `NV2080_CTRL_CMD_GPU_PROMOTE_CTX` (`0x2080012b`), then allocates a 3D object to initialize the golden context. `r535_gr_chan_new` promotes context again for each ordinary channel. A raw no-op/fence packet after only channel allocation would skip this required initialization and could hang. The preflight now decodes the first of those inputs; it deliberately does not submit.

The `gr_golden` owner now turns KGR sizes into page-rounded VRAM reservations with Nouveau's alignment rules. It borrows the exclusive `HostVramEpoch` and stores all nine reservations in `DisplayVram`, which keeps them occupied after errors. The R535 `PROMOTE_CTX` call returns a correlated receipt; a separate C797 allocation and FREE pair must also succeed before `GoldenLease` exposes global *physical* buffers. Golden GPU VAs cannot be reused in an ordinary channel VAS. The owner retains its allocations on timeout or uncertain RPC outcome.

The remaining implementation must map each golden context buffer into its own VAS, prove a golden-context promotion and C797 init receipt, then map the shared physical buffers and private MAIN/PATCH buffers into the submission channel's VAS and promote that channel. `copy_vm` currently maps one 2 MiB window, so the actual GR context mapper must handle multiple windows or use a verified R535 MAP_MEMORY_DMA path. Only then should a build enable the bounded 40-byte no-op/fence packet. Retain all context, instance, USERD, GPFIFO, push, and fence backing on timeout until a verified stop/reset, just as CE2 does.

The x17 [v7r3 Linux/NVK capture](data/x17_r535_ventoy_v7/HARDWARE_RESULT_A8966226_2026_12_03.md) proves the CPU-side GPFIFO encoding on this machine: the same push VA has 36-byte control and 116-byte copy entries, encoded as byte length shifted by 8 in dword 1. The copy producer dump has two `NVC1B5_LAUNCH_DMA` decodes, while R535 allocates the Ampere copy object `0xc7b5`; the decoder name is not its allocated class. The capture has no 3D draw stream or proof that physical GR ran. Runlist and CHID values are allocation-dependent, so the Linux values 0/24 are not SexOS requirements.

## First SexOS hardware gate

1. Query the existing R535 device class list on the device and require `0xc797`. Allocate a GR channel/object in a fresh GPU epoch, recording its actual runlist, CHID, RM object handle, doorbell token, and method buffer size. The pushbuffer's `SET_OBJECT` uses the class ID `0xc797`; the RM allocation handle is separate, as in the existing CE2 path.
2. Map separate push and coherent fence pages into that channel's VAS. Seed a nonzero sentinel in the fence; use a distinct, nonzero completion token. Keep both pages, the channel backing and the RM handles pinned until a matching fence or verified channel stop/free.
3. Publish the 40-byte packet and GPFIFO entry with the CE2 ordering (packet → ring entry → USERD GP_PUT → doorbell). Capture GP_GET/GP_PUT, CHRAM, the raw entry, the fence before/after, GSP fault notices, and VT-d counters. A successful fence proves the 3D subchannel consumed the methods and completed its report semaphore; it does not prove rasterization. GP_GET alone proves only fetch.
4. On timeout, do not retire mappings from the elapsed deadline alone. Stop/free the channel and confirm quiescence or retain the whole generation in quarantine. Do not advance to a draw on a dirty epoch.

## Offscreen draw oracle, with no monitor

The next Void R535 capture should compare **no draw** and **one deterministic tiny triangle** on a 32×32 RGBA target using the same queue family, fixed shaders and clear color. Submit/fence both, copy the image to host readback, compare all bytes and record hashes. Keep separate bounded windows for setup, no-draw and draw; require zero trace drops. Use the v7r3 `NVK_DEBUG` push dump and armed GPFIFO readback, then add a direct producer-to-EXEC descriptor VA/length join so the ring entry is linked to the actual 3D push. Capture `0xc797` class/object allocation, GR engine/runlist binding, `DRAW_VERTEX_ARRAY` methods, shader and target state, semaphore/fence, and any GSP/IRQ/fault events. `vkCmdClearColorImage` alone is not a sufficient GR oracle because it may run on a copy or compute path. Powered HDMI scanout is a separate test.

Primary R535 method source: [NVIDIA `clc797.h`](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/class/clc797.h). Mesa's [NVK hardware docs](https://docs.mesa3d.org/drivers/nvk/hardware_docs.html) explain the push header forms, subchannel 0 for 3D, and fence/barrier behavior. The x17 v7r3 record remains the authority for its Linux command transport; SexOS must prove its own GR execution and data integrity.

## Bounded 4×4 attachment clear comparison

The offline `ClearState` reference covers an uncompressed, pitch-linear
target with 128 bytes per row, one layer, and explicit 1×1 sampling. It
describes the effective `CLEAR_SURFACE` method from NVK's MME expansion.
Preserve that distinction when decoding the producer push and the methods
emitted by the macro. The reference completion tail places a render
`WAIT_FOR_IDLE` after the effective clear, followed by the proposed SexOS
one-word C797 report release with report and ROP flushing enabled. NVK
selects the render wait for attachment writes. The class header supplies
the report fields. These sources establish the encodings. Physical
visibility through PRAMIN still needs a hardware receipt. [Mesa 25.0.3
attachment state](https://github.com/chaotic-cx/mesa-mirror/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_cmd_draw.c#L1048-L1078),
[clear macro and payload](https://github.com/chaotic-cx/mesa-mirror/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_cmd_clear.c),
[render barrier](https://github.com/chaotic-cx/mesa-mirror/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_cmd_buffer.c#L385-L515),
[R535 class fields](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/class/clc797.h).

Before opening graphics publication, collect a lossless Linux GA104/R535
attachment-clear reference with a fenced no-clear control, known initial
pixels, and an exact pitched RGBA8 readback. Correlate the ordinary C56F
channel, C797 object, decoded setup and effective clear, completion, and
physical target bytes in one channel and submission epoch. Keep the Linux
completion mechanism in the evidence if it differs from the proposed SexOS
report. The v6 raw promotion pairs cover ordinary children and the v7r3 ring
capture covers CE copy. Fresh golden VAS adoption and C56F/PDB binding,
successful golden promotion and C797 init, ordinary child admission, and the
standalone SexOS C797 fence remain prerequisites before a SexOS clear.

The comparison helper requires a distinct nonzero fence sentinel before
publication, the expected token after completion, the entire proposed
completion tail in order, and all 16 target pixels. On an ambiguous
result, retain the channel, RM objects, VAS, target and DMA leases until
independently verified retirement or reset.
