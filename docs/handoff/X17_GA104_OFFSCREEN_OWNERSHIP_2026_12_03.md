# GA104 offscreen target and first GR fence ownership

The graphics-only `graphics_offscreen` module prepares one private 4 KiB
local-video target for a 4×4 RGBA8 test (64 readback bytes). It reserves the
page through the *Ready* golden context's exclusive host VRAM epoch, so the
physical slot remains occupied even if its receipt is dropped. It returns an
unprivileged, read/write `gr_vm::MappedExtent` for the child VAS, and can write
and verify a zero page through PRAMIN **before** making the mapping live. This
CPU zero is an initial condition, not evidence of GPU clear or draw execution.

The same module allocates an ordinary C797 object only with a typed promoted
child channel plus a matching scheduled GR0 receipt. It validates a full,
correlated R535 allocation reply and retains no interpretation of RM-owned
output bytes. `OffscreenFence` holds distinct coherent push/fence DMA pages
and the target receipt, checks their VA and bus ranges, and copies the
existing C797 no-op/one-word semaphore packet into the private push page.
It has no GPFIFO publication method. Callers must keep the child owner,
golden owner, VAS, channel and `OffscreenFence` live through completion or a
verified stop/reset. An RM allocation reply and host packet test do not prove
GR execution.

The [NVIDIA R535 C797 header](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/class/clc797.h)
defines the class and fence methods; [Nouveau v6.13 R535 GR
setup](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/gr/r535.c)
requires golden context initialization and child promotion. The accepted
[v7r3 trace](data/x17_r535_ventoy_v7/HARDWARE_RESULT_A8966226_2026_12_03.md)
contains CE copy traffic, not a C797 render packet. Mesa NVK 25.0.3 remains
the producer to capture, as specified in the [draw oracle
request](X17_GA104_FIRST_OFFSCREEN_DRAW_ORACLE_2026_12_03.md).

## Remaining gate

First, an opt-in x17 run must prove the fresh golden C797 initialization,
child BIND/SCHEDULE/PROMOTE, ordinary C797 allocation, clean VT-d/GSP state,
mapped private target/push/fence pages, then a bounded no-op fence. Keep all
backing pinned after timeout until teardown/reset is verified. Separately,
the current `ChannelContextOwner::stage_and_attach` stages exactly eight
command pages and eight context spans; `gr_vm` currently rejects more than
16 spans. Its owner must be extended to retain and stage a seventeenth
offscreen-target span before the local-video page can be attached. The
new target reservation alone is not a live GPU mapping. Separately,
the no-draw/draw Void capture must provide raw NVK producer bytes joined to
the EXEC descriptor and GPFIFO publication, with fence and full 64-byte
readback. Only that capture can justify encoding a first C797 clear/draw
stream and its shader/render-target state. HDMI is independent.
