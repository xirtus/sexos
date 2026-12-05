# Kernel ask from the Mesa NVK port: program memory lent to the GPU at GiB scale

For the kernel train. Asked by lane L07 (thread "Port Mesa NVK for real Vulkan"),
agreed in shape with the RTX driver thread on 2026-12-05. No kernel code is written here.

## Why

In the agreed NVK contract (`ports/mesa/NVK_SERVICE_DESIGN.md`) a Vulkan memory object is the
program's own heap memory. The GPU service (PD 53) pins it and maps it into its own IOMMU
domain, so the GPU reads and writes it with no copy. The kernel already has almost exactly
this for Files' direct reads: `iommu::lend_client` (kernel/src/iommu.rs:973-1016), with program
consent through `OP_OFFER`, frames taken through `app_resources::heap_frames` under the program
table, and `end_client` (iommu.rs:1027) pointing a dead program's device addresses at a spare page.

## What differs from the Files case

| Today (Files direct read) | Needed for NVK |
| --- | --- |
| Lender (Files) lends to another driver through a shared region `slot` | The driver itself (PD 53) lends to its own domain for a caller it is watching (`app_lifecycle::watch`) |
| Device may only write the pages (`WRITE`) | Device reads and writes; a read-only loan is useful too |
| An offer is used up by one loan, loans are short (one read) | Loans live as long as the Vulkan object: minutes to hours |
| Window 128 MiB per domain (`WINDOW_BYTES`), 64 loans (`MAX_LOANS`), 4 KiB pages | First target 1 GiB per program and several programs: a few thousand loans or large extents. RTX thread measured IOMMU table frames at 572 of 1024 used at boot; 1 GiB of 4 KiB pages needs about 512 more, so the frame cap must rise or loans must use 2 MiB pages where the heap has them |
| Loan is one contiguous device range | Same is fine; the service maps device addresses into GPU page tables page by page |

## Rules the service relies on

1. The program must have offered exactly that range (consent), and only pages `grow` gave
   its live run qualify, as today.
2. While lent, a page is not freed, shrunk away, remapped or handed to Denim. Today
   `heap_frames` refuses Denim-held pages and `iommu::lent` exists for this check; please
   confirm heap shrink and `retire` also refuse or wait.
3. When the run ends the device addresses go to the spare page until the service gives the
   loan back (after its own semaphore release proves the GPU is done). The loan record must
   outlive the program's run for that reason.
4. Quotas are per program and global, exhaustion fails closed.

## Host tests this lane can supply

A model of offer, lend, exit and give-back orderings for `fuzz/models` once the shape is
accepted, and the Mesa-side allocator that makes only page-aligned, grow-backed objects.
