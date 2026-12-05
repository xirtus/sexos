# GA104 device creation budget for Mesa 25.0.3

The current service fails device admission even when the inventory is
populated with otherwise qualifying test values. Its one 32 KiB backing
cannot hold the 128 KiB sampler table alone. Suballocation does not add
capacity. The BOs must be visible together in the VAS of their consuming
channels. The existing private resource VAS and one-shot fixture do not
supply that capability.

## Live GPU allocations

This profile covers GA104 with Mesa's stock single graphics/compute/transfer/
sparse queue family, one queue, descriptorBuffer disabled and no forced EDB
buffer views. Sizes are traced from the pinned source. All rounded amounts
assume 4 KiB backing pages. [Mesa 25.0.3 source archive](https://archive.mesa3d.org/mesa-25.0.3.tar.xz)

| Allocation | Request and placement | Lifetime at startup |
| --- | --- | --- |
| Zero page | 4,096 B LOCAL, mapped for write | Written once and unmapped. BO stays live until device teardown. |
| Image descriptor table | 1,024 × 32 B = 32,768 B LOCAL, 256 B alignment, mapped for write | Null TIC occupies slot zero. Initial BO stays until growth or teardown. Growth temporarily holds old and new BOs. |
| Sampler descriptor table | 4,096 × 32 B = 131,072 B LOCAL, 256 B alignment, mapped for write | Created eagerly even without a sampler. Initial and maximum entry counts are both 4,096. |
| Queue draw CB0 | 4,096 B LOCAL | Queue creation schedules a zero fill. BO remains until queue teardown. |
| Upload BO | 65,536 B GART, mapped for write | Upload queue init creates a COPY context and a timeline initialized to zero. The CB0 fill obtains the first BO during device creation; the queue retains or recycles it. A 56 B fill command reservation does not reduce the 64 KiB allocation. |
| Initial context-state push | 4 × emitted DWORD count B GART, mapped for write | Allocated while the previous five BOs are live. Submitted and synchronized before unref. The source builder has 4,096 DWORD capacity. Use the actual emitted count when available or reserve 16,384 B. |

Source paths under `src/nouveau/vulkan/` are `nvk_device.c:nvk_CreateDevice`,
`nvk_descriptor_table.c:nvk_descriptor_table_grow_locked`,
`nvk_upload_queue.c:nvk_upload_queue_init/nvk_upload_queue_fill_locked`,
and `nvk_queue.c:nvk_queue_init/nvk_queue_init_context_state/nvk_queue_submit_simple`.
The initial push varies with emitted MME and class-dependent state. The
16 KiB figure is its source upper bound, not an x17 byte-count observation.
The GA104 non-contiguous shader and event heaps and the SLM tracker begin
without GPU backing. The older-class VAB allocation does not apply.
Descriptor-buffer mode or forced EDB can grow the image table during
creation and is rejected by this planner.

## Next protocol limits

* Guarantee 168 KiB for four simultaneous LOCAL objects, 64 KiB for the first GART upload BO, and another 4–16 KiB of GART for the initialization push. Five persistent objects sum to **232 KiB**. The six-object peak is **236–248 KiB**; reserve **253,952 B** to cover the builder bound. The single-object limit must reach **131,072 B**. These are client backing bytes after service, firmware, page-table, ring and context reservations.
* Guarantee three simultaneously live logical contexts for the stock family: upload COPY, combined 3D/COMPUTE/COPY execution, and sparse BIND. NVK sets BIND from the physical queue family's flags even if the application never submits sparse work. Provide a shared channel VAS, CPU-writable mappings for eligible LOCAL and GART BOs, ordered execution with completion waits, and sparse binding. Budget one long-lived upload timeline starting at zero. Backend-specific sync and context implementation storage is additional. In Nouveau, each execution context also creates an internal DRM syncobj. The native service can implement that ordering with its own primitives.
* Use `sexos_nvk_device_blockers` before attempting this profile. Pass actual independently guaranteed capacities and a verified discovery snapshot. With the current wire ABI use `sexos_nvk_resource_v1_limits`. Discovery totals alone do not describe simultaneous capacity, per-object limits, CPU access or common-VA support. A zero mask means the measured startup envelope fits. It does not certify execution, descriptor growth, application allocations, optional features or Vulkan conformance.

The planner lives in the freestanding archive and never changes advertised
capabilities. Device creation still requires successful Mesa backend calls
and physical validation.
