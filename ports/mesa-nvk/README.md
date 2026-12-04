# Native NVK discovery transport

Build from this directory with `make check` (Clang, llvm-ar and a host C
compiler). The static archive contains freestanding x86-64 SexOS objects.
The host tests exercise the decoders and the asynchronous discovery query.

## Owner-task dispatcher

Use `dispatcher.h` for a native caller that combines discovery, bound memory
and fixture submission on one PD53 endpoint. The domain must start with a
clean inbox and funnel **all** PD53 one-word calls through the same owner
task. Forward other tasks' work to that task. The caller supplies its trusted
task ID on each dispatcher call. The library uses caller-owned storage and
requires single-threaded access.

Initialize once, then send QUERY and feed the owner's inbox messages to
`sexos_nvk_dispatcher_receive`. Continue QUERY until `query_status` is
COMPLETE. The first and last epoch observations must agree. Use
`sexos_nvk_query_snapshot` and the existing readiness checks for capability
decisions. To allocate, begin on `dispatcher.memory` with the dispatcher's
slot and send MEMORY for each step. Destroy through the same route. For the
fixture use CREATE, DISPATCH and POLL. ACCEPTED permits polling. Only a
COMPLETE poll reports verified completion. Drivers can interleave the three
routes at reply boundaries. OCCUPIED leaves the original request pending.
RETRY carries the native enqueue failure in `enqueue_status`.

A timeout leaves ownership of the reply with its pending route. Resume
receiving on that route before sending more work. Supply trusted lifecycle
observations via `sexos_nvk_dispatcher_observe_epoch` before processing
queued replies when PD53 restarts or is lost. An observed change, malformed
reply or unaccounted PD53 reply makes loss sticky across all routes. Late
replies are consumed while lost. Recovery needs a fresh inbox or independent
proof that the old inbox and producer are quiescent. The wire format cannot
detect an unobserved restart or a duplicate arriving during another request
with the same reply word. A normal service call must generate at most one
reply. The service still chooses which resource or submit operations it
can perform in a given build.

A native domain holding a route to PD53 calls
`sexos_nvk_request_identity(endpoint_slot)`. The return value is the kernel
enqueue status. Following successful enqueue, its normal inbox dispatcher
passes the reply message type, kernel-stamped sender PD and arg0 to
`sexos_nvk_read_identity`. Serialize PD53 requests on this inbox because
the reply ABI has one word and lacks a request ID. The boot policy currently
grants Spindle this route. A future direct-linked NVK harness needs an explicit
route grant. Do not pass the service's PCI or DMA lease to the harness.

Version one captures the PCI vendor, product, bus and devfn from the service
lease and the chipset from the accepted BOOT0 reading. It describes the
service's startup observations, even when later firmware initialization fails.
Zero means the service has no observation and all ones means refusal.
A service restart needs a fresh query.

`sexos_nvk_request_capability(endpoint_slot, selector)` sends version 1 of
`NVK_CAPABILITY_OP` (`0x4e564301`) with `(arg0, arg1, arg2) = (1, selector, 0)`.
After enqueue, pass the PD53 reply and outstanding selector to
`sexos_nvk_read_capability` in the same serialized inbox dispatch. A tagged
reply has high byte `0x4b`, protocol version 1 in bits 55:52, selector in
bits 51:48, and a 48-bit value. Zero whole-word means unavailable; all ones is a protocol
refusal. Unknown selectors, versions and nonzero reserved arguments are
refused. The selectors are:

| Selector | Meaning | Current reply |
|---|---|---|
| 0 | PD53 incarnation from the crash-log restart count plus one | Actual epoch once identity is available |
| 1 | Client-accessible engine class bitmask (NVKMD engine order) | 0 |
| 2 | Client-accessible VRAM heap bytes | 0 |
| 3 | Client-accessible GART heap bytes | 0 |
| 4 | Client-accessible GPU VA bytes | 0 |
| 5 | Client sync capability bitmask | 0 |

The service reports zero client capabilities while its allocations, VAS and
channels remain limited to diagnostics or bounded bring-up. Treat the epoch
as an opaque value.

The native enumeration caller zero-initializes a `sexos_nvk_query`, then calls
`sexos_nvk_query_enqueue` with its GPU endpoint slot. On `WAIT`, forward inbox
messages to `sexos_nvk_query_receive`. On `SEND`, enqueue the next step or
handle the last kernel enqueue error. The query reads the epoch, PCI
identity, all five capability values, and the epoch again. It accepts a
snapshot only after matching epoch replies. Serialize the entire query with
other PD53 requests on the domain inbox. On timeout, keep the query pending
until the reply is drained or the inbox is replaced. The reply has no request
ID, so starting a new query early could consume a stale response.

On `COMPLETE`, call `sexos_nvk_query_snapshot` to read the observed inventory.
The [device admission planner](DEVICE_ADMISSION.md) checks the separate
GA104 create-device memory and operation requirements.

Use `sexos_nvk_discovery_ready` before creating a Mesa 25.0.3 physical device.
It requires a protocol version, nonzero epoch, NVIDIA identity, graphics,
compute and copy engines, timeline sync, accessible VRAM and GART, and at
least 4 GiB of VA. The present service inventory leaves that gate closed.
A native NVK backend also needs the service's memory, VA, context, submit
and sync operations and an audit of the capabilities Mesa derives from
device data. The first on-device transport check should compare the
snapshot with the service's PCI and BOOT0 receipts.

## Presentation contract v1

`presentation.{h,c}` is a freestanding, host-tested service state machine in
`libsexos_nvk_presentation.a`. It specifies the first native WSI path before
adding a SexOS platform to Mesa. It is not an implemented PDX endpoint,
SDL Vulkan surface, swapchain, or proof of visible hardware output. The
service must authenticate the calling PD's surface route and retain backing;
a ticket is a scoped identifier, not a capability to map another PD's memory.
The C struct is an in-process contract. A future PDX message must encode
fields explicitly and reject unknown versions, sizes, and flags.

Version 1 negotiates `STAGING_COPY` only: 2–4 service-owned linear XRGB8888
images, width, height, stride, modifier zero, and a nonzero service epoch.
The producer finishes its render and copy to CPU-visible staging before
signaling `producer_done_value`. Display waits for that value, copies pixels
into its own scanout allocation, and publishes after the copy completes.
Release is separate from producer completion: after replacement or detach,
Display signals a rising release value. Reacquire requires observing it.
The service retains backing through pending copies, flips, callbacks, and
reset quiescence. This version advertises no shared images, direct scanout,
external handles, or cross-device visibility.

`acquire` yields an epoch/generation/serial ticket and previous release wait.
`queue` accepts only that ticket and a rising frame sequence. `publish`
requires producer completion, moves the previous visible image to release
ready, and refuses a frame older than the last publication. `release`
requires replacement or detach and a rising release value. `discard` returns
an acquired image or a queued image after producer completion. Resize marks
the chain out of date; recreate requires detach, release, discard, and
observed release completion for every old image. A new generation makes old
tickets stale. Service restart changes the epoch. Device loss stops every
transition; new backing must wait for verified quiescence. The service
serializes transitions on each surface.

The Display BOOT frame layout is packed XRGB8888 with `pitch=width*4` in
`crates/sex-pdx/src/display_frames.rs`. GA104 HDMI uses a separate linear
XRGB8888 allocation with 64-byte pitch units and 256-byte aligned offsets
in `crates/sex-gpu-nv/src/scanout.rs`. Its CE2 upload converts and fences
strips before flip. The copy service must validate both layouts and bounds.
The internal x17 panel is Intel-owned in the recorded configuration.

Mesa 25.0.3's `src/vulkan/wsi/wsi_common.c` calls the platform swapchain's
`acquire_next_image`, sets `wsi_image.acquired`, and later invokes
`queue_present` after queue submission. `src/nouveau/vulkan/nvk_wsi.c` still
initializes WSI with a DRM primary fd and sets `supports_scanout=false`.
A native platform must bridge these callbacks to this contract, map service
results to Vulkan results, signal acquire semaphores after release completion,
and advertise only supported present modes and formats. Source: [pinned Mesa
25.0.3](https://archive.mesa3d.org/mesa-25.0.3.tar.xz), inspected at those
files.

`make check` builds the freestanding archive and tests delayed producer and
release completion, stale tickets, resize drain, frame reordering, device
loss, and invalid capability negotiation. Physical gates remain: PDX with
caller authentication, a Mesa platform backend, scanout pixel verification,
visible sequence and resize on the external monitor, and reset teardown on
x17.
