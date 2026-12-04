# Native NVK discovery transport

Build from this directory with `make check` (Clang, llvm-ar and a host C
compiler). The static archive contains freestanding x86-64 SexOS objects.
The host test executes only the message decoder.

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

For Mesa 25.0.3, consume this archive from the native instance enumeration
path preceding nvkmd physical-device construction. An observed candidate
still requires engine classes, topology, accessible heaps, synchronization
and service generation before advertising a Vulkan physical device. The
archive exports no ICD entry points. The immediate integration test is a
single request/reply through a granted endpoint on a SexOS boot, compared
with the service's PCI and BOOT0 receipts.
