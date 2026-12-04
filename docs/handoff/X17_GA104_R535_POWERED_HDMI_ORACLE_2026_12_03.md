# x17 GA104 R535 powered-HDMI owner oracle

Draft capture design, 2026-12-03. No ISO was built or staged, and no x17
command was sent. The immediate comparison is SexOS v224: a powered sink was
found, SOR0 was acquired, and the first C67D owner packet reached PUT=GET108.
FE moved through `CTX_DMA_LOOKUP` to idle, but bit 27
(`NOTIF_WRITE_PENDING`) was never sampled, the VRAM notifier stayed zero,
and no active exception or VT-d fault was observed. This is a request for a
same-card *working* producer trace, not evidence that any one missing flag
has been identified.

## Exact reference and bounded workload

Use the accepted Ventoy **Nouveau 6.13.8 / GSP firmware 535.113.01** boot,
Mesa NVK 25.0.3 and v7r3 export identity from
[v7r3's verified receipt](data/x17_r535_ventoy_v7/HARDWARE_RESULT_A8966226_2026_12_03.md).
Make a separate, uniquely named HDMI image/profile using the
[follow-on harness](data/x17_r535_follow_on_harness/README.md). Preserve the
v5–v8 ISOs and raw captures. Keep the same powered LG sink, HDMI cable and
selected input as the SexOS trial. First collect a **connected idle** control;
then perform one first modeset to a supported mode with a small, known static
XRGB8888 pattern and a second distinct flip. Confirm each pattern on the
physical display and record the monitor's reported mode. Do not combine this
profile with CE/GR sweeps, reset, or fault injection. An unconnected port is a
`SKIP_NO_SINK`, not a negative display result.

## Producer hooks and join keys

Instrument only the named producers in the *pinned* Nouveau source. Each raw
record carries boot ID, capture epoch, phase, monotonic timestamp, sequence,
PCI BDF `0000:01:00.0`, C67D class and head/channel ID where known. Use a
bounded binary buffer with explicit dropped/truncated counts and no per-word
console printing. These are **read-only records** around existing driver
operations; do not add register writes.

| Boundary | Producer and bytes to retain | Question answered |
| --- | --- | --- |
| GSP display owner | [`r535_disp_oneinit`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/disp/r535.c#L1444-L1485), [`r535_disp_init`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/disp/r535.c#L1431-L1442) | Raw `WRITE_INST_MEM` input/reply, instance VRAM base/size, address/cache attributes, display client/device/common/root handles and successful alloc status. Join all later RAMHT and channel records to this owner, not just a reused handle value. |
| C67D pushbuffer | [`nv50_dmac_create`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/dispnv50/disp.c#L232-L303), [`r535_chan_push` and `r535_dmac_init`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/disp/r535.c#L80-L114) | Raw `NV2080_CTRL_INTERNAL_DISPLAY_CHANNEL_PUSHBUFFER_PARAMS` and `NV50VAIO_CHANNELDMA_ALLOCATION_PARAMETERS` request/reply, pushbuffer BO physical target and CPU map, limit, snoop, class, instance, valid, initial offset, RM parent/child handles. Record success before attributing any later PUT to the channel. |
| Sync context and RAMHT | [`nv50_dmac_create`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/dispnv50/disp.c#L274-L303), [`r535_dmac_bind`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/disp/r535.c#L156-L163), [`gv100_dmaobj_bind`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/dma/usergv100.c#L35-L52), [`nvkm_ramht_insert`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/core/ramht.c#L55-L89) | Sync handle, 4 KiB VRAM start/limit, descriptor five dwords, RAMHT slot and two entry dwords, client/chid field, GPU-visible readback after insert. Record the actual table size/base and both core and window contexts. Compare against SexOS's raw core entry/descriptor, not a guessed handle hash. |
| Core producer and publication | [`corec57d_init`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/dispnv50/corec57d.c#L30-L65), [`corec37d_wndw_owner` and `corec37d_update`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/dispnv50/corec37d.c#L34-L78), [`nv50_disp_atomic_commit_tail`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/dispnv50/disp.c#L2288-L2320), [`nv50_dmac_kick`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/dispnv50/disp.c#L130-L155) | Capture the **raw dwords**, byte offsets and exact PUT range for init, SOR/head setup, all-window owner assignment, arm, interlocks, UPDATE and disarm. Capture each PUT and subsequent GET, plus the entire selected BO slice before publication. Decode only afterward with pinned C57D/C67D headers. Preserve ordering: Nouveau's first owner UPDATE is separate and non-interlocked before window-dependent work. |
| FE, notifier and fault | At first owner PUT and [`corec37d_ntfy_init` / `corec37d_ntfy_wait_done`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/dispnv50/corec37d.c#L82-L101) | Capture four sync words before reset, immediately after reset, and at completion; CPU-visible sync BO address/offset. Sample `NV_PDISP_FE_CHNSTATUS_CORE` (`0x610630`) narrowly: first value, bounded tight burst, one sample per existing wait iteration, last value, bit-27 ever seen and stage/state masks. Also read final `NV_PDISP_FE_EXCEPT_CORE/ARG/ERR` (`0x611020/24/28`), block and display-error status. Report notifier `FINISHED` only from actual sync memory. [`GA102 FE fields`](https://github.com/NVIDIA/open-gpu-doc/blob/master/manuals/ampere/ga102/dev_display_withoffset.ref.txt#L421-L480) define the interpretation; GET advance alone proves fetch, not UPDATE completion. |
| Link and visible result | [`r535_sor_hdmi_ctrl`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/disp/r535.c#L558-L585), [`sorc37d_ctrl`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/dispnv50/sorc37d.c#L29-L40), [`headc57d_mode`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/dispnv50/headc57d.c#L202-L244), R535 HPD/IRQ event handlers | Log connector/encoder/DCB path, powered HPD, EDID byte count and private raw capture hash, RM SOR/head/display ID, exact HDMI enable/SCDC RPC results, mode timing and head/SOR method dwords. Record vblank/scanline progress and the two visible patterns separately from an offscreen fence. |

The capture must also preserve the v5 bounded R535 RPC log through the first
display update. A host method trace and an RPC trace share boot/epoch/phase
IDs; later decoding must not pair equal handle values across different owner
generations. If any producer is unavailable in the pinned tree, mark its
field `UNOBSERVED` and fail the claimed complete join.

## Export contract and decision gate

Reuse v7r3's Ventoy PARTUUID `a1f12885-01`, UUID `4E21-0000`, exFAT label
`Ventoy`, and USB-parent checks, its per-phase `command.txt`, bounded output,
startup export, and SHA-256 manifest. Add `idle-connected`, `first-modeset`
and `flip2` phase directories. Every phase records exact kernel release,
Nouveau module hash/vermagic/signature, GSP firmware hash, instrumented source
and patch hashes, capture binary hash, GPU BDF/device ID, EDID hash, mode,
exit status and all loss counters. Keep **raw EDID private on Ventoy/local
evidence storage**; a public handoff needs only its digest, byte count and
mode summary. Export and verify before automatic reboot; preserve failures
with an explicit reason. No missing file, overflow, stale epoch or failed
visible pattern can be called a complete oracle. Rehearse build, module
placement/signature, parser fixtures, disposable QEMU export and manifest
verification before staging; QEMU has no GA104 and can only test plumbing.

The decisive comparison is: on the same R535 card and powered sink, does a
working Linux owner packet show a different C67D method/ordering, sync
binding, FE state transition or notifier write from v224? If Linux's first
owner notifier is also absent but visible pixels still appear, record that
fact rather than forcing a fabricated `FINISHED` receipt. An R535 Linux trace
maps observed inputs and outputs; GSP-internal display decisions remain
unobserved, and SexOS still must prove its own DMA lifetime, pixel output and
same-boot recovery.

## What the current Void 595 boot can establish

Void's proprietary **595** binding can check the physical HDMI port, HPD,
EDID identity, supported timing, monitor-reported active mode and visible
pixels on this exact x17. It can provide a useful cross-check for cable,
sink and route stability. It **cannot** run the Nouveau `r535_*`,
`corec57d_*` or `nv50_dmac_*` hooks while proprietary NVIDIA owns the GPU;
its 595 GSP request/reply bytes and producer ordering are not a byte-for-byte
R535 reference. Switching to the pinned Ventoy R535 Nouveau environment is
required for the comparison above. The proprietary firmware's internal
branches remain unobservable in either boot.
