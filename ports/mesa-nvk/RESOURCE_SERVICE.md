# GA104 bounded memory and VA service

Building sexgpu-nv with `nvk-resource-service` enables on-demand resource calls for a native caller that holds a GPU endpoint. Use `resource.h` to enqueue calls, wait for each PD53 reply, and issue every operation on the object from the task that allocated it. Serialize calls at the PD level because replies share the caller domain inbox. The default service replies unavailable.

The endpoint accepts one allocation in the original GPU and service epoch. Choose local VRAM or coherent system memory with a size from 4096 through 32768 bytes in 4096-byte increments and alignment 4096. VRAM uses the existing R535 memory-list registration of a private 32 KiB reservation after the BOOT lease, framebuffer, and sleeping heads pass qualification. Coherent system memory uses a zeroed prefix of the service's exclusive DMA tail beyond the page tables. The returned handle identifies the memory domain and first epoch.

Reserve the same size and alignment as the allocation. The owner receives the fixed GPU VA 0x02000000 and can map the whole object read/write once. Mapping stages the requested number of 4 KiB leaves in a private coherent hierarchy, attaches the root to a fresh R535 external VAS, and waits for TLB invalidation. Unmapping detaches and destroys the VAS. Release the reservation before freeing an object that had one. Free acknowledges retirement of the logical object and, for VRAM, the R535 registration. The service retains all table and memory backing until reset, including on abandoned requests or uncertain hardware replies.

The transport supports allocation and GPU VA lifetime operations. CPU mappings, additional objects and VA ranges, remapping, execution, and synchronization require further backend work. Hardware validation remains pending. This service leaves NVK capability advertisement unchanged.

## NVKMD bound memory client

Mesa 25.0.3's `create_mem_or_close_bo` in
`src/nouveau/vulkan/nvkmd/nouveau/nvkmd_nouveau_mem.c` allocates a VA for
the BO, binds the whole BO at offset zero and returns the bound memory.
`bound_memory.h` implements that sequence over the resource endpoint for
linear GPU-only objects. Pass the requested bytes, a placement, and either
zero for default alignment or a power of two through 4096. The client rounds
the allocation and VA size up to a page. Larger alignments and requests over
32 KiB fail before any PDX call.

Zero-initialize the object and call `sexos_nvk_memory_begin`. From the owner
task, call `sexos_nvk_memory_enqueue` to advance each operation and route
incoming messages through `sexos_nvk_memory_receive`. The domain dispatcher
must serialize this sequence with other PD53 calls. An enqueue failure can
be retried. A timeout after a successful enqueue requires draining the pending
reply. Only BOUND publishes a usable VA. After all uses have finished,
`sexos_nvk_memory_destroy` starts unbind, release and free through the same
dispatcher. FAILED means creation failed and all known resources were
retired. QUARANTINED requires recovery at the service/epoch level. Inspect
`failure` for creation errors and `cleanup_failure` for teardown errors.

This archive can supply the transport half of a SexOS NVKMD memory backend.
Connecting Mesa's device ops requires an owner-task dispatcher, memory flag
translation, and support for the larger and concurrent allocations requested
during device creation. CPU mapping and executable channel VA sharing still
require additional service contracts. The fixture submission uses a separate
context and backing.

## Device zero page and native inbox

Mesa 25.0.3's `nvk_CreateDevice` allocates a 4096-byte zero page, writes
zeros, then passes its GPU VA to `nil_fill_null_tic`. PD53's coherent
system allocation clears its entire backing before acknowledging the handle.
For a SexOS backend this provides the required contents without a temporary
CPU mapping. Begin this specific allocation with `sexos_nvk_zero_page_begin`
after discovery. RETRY means the initial allocation send can be retried
through ROUTE_MEMORY. Send the reserve and bind steps through that same route.
Publish the VA only after BOUND and keep the page private and unmodified for
the lifetime of the device. Retire it with the normal memory destroy flow.

The native owner can call `sexos_nvk_runtime_poll` once per event-loop
iteration. This executes the SexOS nonblocking listen syscall on slot zero.
On FORWARD the caller must dispatch the returned message, including all three
argument words and its sender identity. EMPTY leaves the pending operation
intact and lets the owner perform other work or use its own wait policy.

The GPU page still belongs to the private resource VAS. Mesa integration
must wrap it as an NVKMD memory object with the owning device's address space.
Earlier upload-queue creation needs a copy context and timeline. Subsequent
descriptor allocations need additional memory objects. The zero-page call
does not satisfy those device-creation dependencies.

## Memory object ownership

Call `sexos_nvk_memory_publish` on the device's stable dispatcher after a
normal or zero-page allocation reaches BOUND. Publication creates the first
reference exactly once. Use `sexos_nvk_object_private_binding` to inspect
its page-aligned size and address in the **private resource VAS**. Check the
return value before reading the result. Route reference changes to the owner
task. The final `sexos_nvk_object_unref` starts unbinding; continue sending
ROUTE_MEMORY and draining replies until RETIRED or QUARANTINED. After
publication the object owns retirement, so every lifetime holder must use
these reference operations. Keep the dispatcher alive throughout teardown.
After device loss existing references can drain locally and the service keeps
its quarantined backing.

In Mesa 25.0.3 `nvkmd_mem_init` in `nvkmd/nvkmd.c` sets the device, ops,
size, bind alignment and an initial reference. Mesa's `nvkmd_mem_ref` and
`nvkmd_mem_unref` manage atomic references; the final unref unmaps, untracks
and calls `mem->ops->free`. A future Mesa backend can hold one transport
reference per Mesa object and drop it from that free callback on the owner
task. The transport's owner-task references do not replace Mesa's atomic
references. NVK's null-descriptor call site in `nvk_device.c` reads
`dev->zero_page->va->addr`. Wiring a Mesa VA there requires binding the
object in the same VAS as its consuming channel. The current private address
can be inspected and retired but cannot serve that call site.

## Concurrent linear allocations

Mesa 25.0.3 keeps several memory allocations live during device setup,
including the null-descriptor page and descriptor table backing. The
native memory pool supports concurrent logical allocations of the same
placement inside one private bound BO. To use it, allocate and bind up
to 32 KiB and call `sexos_nvk_pool_open` instead of publishing the parent
object directly. The pool owns the entire BO. Each successful
`sexos_nvk_pool_alloc` gives its caller a device-local handle and a
disjoint, page-rounded range. `sexos_nvk_slice_binding` resolves that
range inside the resource VAS. Closing the pool stops allocations. Existing
slices retain the backing until their owners free them and the final drop
begins PD53 retirement.

Use this only for device-internal objects of compatible placement and
lifetime. Free a slice after its consumers finish. Reused pages retain
their previous contents. If initializing the null-descriptor page from
fresh coherent backing, allocate its page before any reuse and retain it
until device teardown. Keep the dispatcher address stable and discard all
handles before reusing its storage. These allocations share one service
handle and do not provide cross-task isolation or additional capacity.
Mesa's initial 32 KiB image table and its separate 4 KiB zero page already
exceed this backing limit together. A consuming channel still needs the
same GPU VAS. The private binding cannot supply that channel. The reported
Vulkan capabilities remain zero.
