# GA104 compute admission from the R535 copy baseline

The x17 has verified CE2 VRAM copies, but it has **not executed a compute grid in SexOS**. This lane adds a host-side packet draft, GR route discovery, and a channel allocation preparation gate. It does not publish a GPFIFO entry or grant a GR channel. The GPU server now logs `c7c0` in its R535 device class receipt so the next signed hardware run can confirm class-list support directly.

## Evidence already in hand

| Observation | What it establishes | Limit |
| --- | --- | --- |
| Void v6 R535 bounded RPCs allocated `0xc7c0` three times in control and copy phases | GSP-RM can create an Ampere compute class object in that Linux run | No compute dispatch or output was recorded |
| Void v7r3 queue family 0 had flags `0xf`; two 4096-byte NVK copies matched full readback | The pinned NVK queue advertises compute and the transfer path works | The v7r3 command stream is copy-only |
| SexOS v146/v147/v149/v150 completed guarded CE2 round trips and bounded fences | A working R535 GSP transport, VAS, GPFIFO, CE and teardown basis | CE2 runlist/channel numbers do not imply GR route or compute ownership |
| `sex-satin` has C7C0 method and QMD v03_00 encoders checked against committed NVIDIA class headers | Host code can form a candidate command and release fence | Encoding alone is not hardware execution |

The x17 v7r3 raw GPFIFO entries encode byte length in high-dword bits 30:8, equivalent to the Satin dword count in bits 30:10. The 36-byte and 116-byte oracle entries at `0x3ffffa0000` are host checked in `tests/compute_probe.rs`. The v7 decoder still lacks a direct producer-to-EXEC join; the numbers are not a compute trace.

## Code boundary

`compute_probe::draft` requires the live R535 class list to contain `0xc56f` and `0xc7c0`, validates disjoint and representable program/root/QMD/scratch/output/push/fence GPU VAs, bounds the grid, scratch commitment and QMD root size, and returns QMD bytes, a compute setup/dispatch push packet, a GPFIFO entry encoding and a nonzero fence token.

`fifo::DevicePage::gr_routes()` distinguishes RM GR engine types `1..=8` from copy engines `9..=18`. `HostCopyChannels::reserve_gr()` uses the same epoch-wide USERD page bitmap as CE reservations. `compute_channel::GrChannel::prepare()` requires a route-matched reservation and an attached external VAS; it validates that a proposed 2 MiB private page-table window covers every program, root, QMD, scratch, output, push, fence and GPFIFO-ring page with a valid 4 KiB leaf. Writable windows require writable leaves. It then encodes the 360-byte R535 channel allocation parameters with the discovered GR engine type.

The map list is a preparation plan, not a pin or stage receipt. This library planner cannot prove the backing leases still exist, the leaf images have reached VRAM or coherent DMA, the root belongs to the same GPU epoch, or the route is still active. It never allocates an RM object, schedules a GR channel, writes USERD, rings a doorbell, or retires memory. The eventual owner must verify mapping capabilities and keep every backing page pinned until the fence completes or physical reset is proved.

The server now has a separate default-off `diagnostic-compute-admission` path. On a fresh GA104/R535 epoch it requires C56F/C7C0 classes, one qualified GR0 route, a correlated 1600-byte GR context-buffer inventory, an unused fixed CHID, and the FIFO method-buffer size. It carves eight command/data pages, five page-table pages, instance, USERD, and method backing from the held BOOT DMA lease. It stages the private 2 MiB page-table window, allocates/attaches an external VAS, invalidates that root, validates the GR C56F allocation parameters, then parks the PD with its VT-d pool retained. The separate `diagnostic-compute-gr-channel-alloc` feature may also issue C56F ALLOC, but still does not BIND, SCHEDULE, create C7C0, or publish GPFIFO work. No x17 run has enabled either feature.

Nouveau v6.13's R535 GR path obtains context-buffer requirements, maps several GR context buffers, calls `GPU_PROMOTE_CTX`, and initializes a golden context before execution. The new inventory query is only the first step. Its reply needs parsing and a pinned context-buffer owner before a live GR channel can safely progress to schedule or compute dispatch. The ordinary FIFO channel's method size uses the same global CE fault-method-buffer size in Nouveau; its special golden channel uses a different VRAM allocation.

The next host-side slice adds `gr_vm` and `gr_channel_context`. `gr_vm` stages up to 128 small-page tables (256 MiB of one VA region) under one coherent root, so the command pages, private MAIN/PATCH context buffers, and six borrowed golden global buffers can coexist in one channel VAS. It checks VA and physical aliases, aperture bounds, and the table lease. `ChannelContextOwner` reserves MAIN/PATCH through the same exclusive `DisplayVram` allocator as the golden context; borrows a `GoldenLease` available only after correlated golden promotion and C797 initialization; and maps the golden physical extents at *new* VAs in its own VAS. It retains command DMA, page-table DMA, private VRAM receipts, the golden borrow, the external VAS, and the correlated child promotion receipt across uncertain responses. No server path yet calls this owner: golden channel mapping and initialization must be wired and verified first.

For ordinary R535 FIFO channels, Nouveau v6.13 `drivers/gpu/drm/nouveau/nvkm/engine/fifo/r535.c` puts the shared `fifo->rm.mthdbuf_size` in `mthdbufMem.size` for every engine and obtains that size through `NV2080_CTRL_CMD_CE_GET_FAULT_METHOD_BUFFER_SIZE` during FIFO one-time initialization. The separate golden GR channel in `engine/gr/r535.c` uses a 0x5000 VRAM method buffer. The existing compute admission uses the shared FIFO query for its ordinary C56F channel; it cannot be reused for the golden channel.

## Next executable proof

1. Capture a separate Void R535 **compute dispatch and no-dispatch control** on the same pinned Nouveau 6.13.8 / NVK 25.0.3 stack. Record a deterministic 4 KiB output and fence, bounded RPCs, NVK push dump, armed GPFIFO readback, class/channel/engine binding, and the direct EXEC descriptor VA/length join. Zero dropped records is required before treating the trace as a byte-level oracle.
2. On a separate signed SexOS diagnostic, verify the staged owner and GR context inventory without submission. Decode the context-buffer descriptors, allocate/map them with one GPU epoch owner, and obtain an acknowledged `GPU_PROMOTE_CTX` before any schedule or C7C0 object. A timeout must keep every lease pinned until independently verified teardown or reset.
3. First submit a no-dispatch packet, then one 1-block program that writes a known output. Require the expected output bytes, fresh fence payload, GP_GET advancement and no GSP/MMU/VT-d faults. Keep all mappings pinned on timeout; stop/free the GR channel and verify reset before reclaiming any page.

No powered HDMI monitor is needed for this headless path. A working Vulkan or CUDA claim requires further execution, resource, fault and teardown coverage.
