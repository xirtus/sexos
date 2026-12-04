# Native NVK discovery transport

Build from this directory with `make check` (Clang, llvm-ar and a host C
compiler). The static archive contains freestanding x86-64 SexOS objects.
The host test executes the identity and capability message decoders.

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
| 0 | Service incarnation epoch from `crash_log::self_epoch` | Actual epoch after identity observation |
| 1 | Client-accessible engine class bitmask (NVKMD engine order) | 0 |
| 2 | Client-accessible VRAM heap bytes | 0 |
| 3 | Client-accessible GART heap bytes | 0 |
| 4 | Client-accessible GPU VA bytes | 0 |
| 5 | Client sync capability bitmask | 0 |

The zero capability values are deliberate: current GPU allocations, VAS and
channels are exclusive diagnostics, not client-owned resources. Do not create
an `nvkmd_pdev` until the service implements memory, VA, context, submit and
sync operations and these inventory values are backed by them. Recheck epoch
before using a resource; stale handles after restart must be rejected by the
future service contract. The reply lacks a request ID, so a caller must know
which selector is outstanding and reject a mismatched reply. Query the epoch
before and after the remaining selectors and discard a changed snapshot.
`sexos_nvk_discovery_ready` gates Mesa's instance enumeration before physical
device construction. Its requirements are a protocol version, nonzero epoch,
NVIDIA identity, graphics/compute/copy engines, timeline sync, accessible
VRAM and GART, and at least 4 GiB of VA. Current zero values keep it closed.
A host decoder test is not a SexOS boot or
request/reply integration receipt.

For Mesa 25.0.3, consume this archive from the native instance enumeration
path preceding nvkmd physical-device construction. An observed candidate
still requires engine classes, topology, accessible heaps, synchronization
and service generation before advertising a Vulkan physical device. The
archive exports no ICD entry points. The immediate integration test is a
single request/reply through a granted endpoint on a SexOS boot, compared
with the service's PCI and BOOT0 receipts.
