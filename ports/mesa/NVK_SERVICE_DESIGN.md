# NVK on SexOS: what Mesa needs from the GPU service (proposal v3)

Status: proposal by the Mesa port thread (lane L07) for the RTX driver thread, 2026-12-05.
Nothing here is built. Source facts are from the pinned Mesa 25.0.3 release
(sha256 5ff426ed…711b, reference tree: branch `vendor/mesa-25.0.3` of xirtus/sexos-surculus);
paths below are under `src/nouveau/`. Service facts are from `crates/sex-pdx/NVK_RESOURCE_V2.md`,
`NVK_SUBMIT_V2.md` and `docs/handoff/NVK_V2_OWNER_EXIT_WATCH_CONTRACT_2026_12_04.md`.
Split: the RTX thread owns PD 53 and its wire; this thread owns everything inside Mesa.

## 1. The whole surface NVK asks of an OS

NVK reaches the OS only through `vulkan/nvkmd/nvkmd.h` (plus `vk_sync` types and WSI).
The Nouveau back end (`vulkan/nvkmd/nouveau/*.c`, 1,252 lines) is the model; the SexOS
back end replaces it one for one.

| nvkmd call | What Nouveau does (file) | What NVK relies on |
| --- | --- | --- |
| `try_create_pdev` | opens the DRM node, fills `nv_device_info`, `bind_align_B` = OS page, one sync type = DRM syncobj (`nvkmd_nouveau_pdev.c`) | identity, class ids (copy/2d/3d/m2mf/compute), `sm`, `gpc_count`, `tpc_count`, `mp_per_tpc`, `max_warps_per_mp`, `vram_size_B`, `bar_size_B` (`headers/nv_device_info.h`) |
| `pdev.get_vram_used` | NVIF query | optional (`has_get_vram_used`) |
| `create_dev` | second DRM open; **VA allocation is done in user space** with `util_vma_heap` over `[4096, 1<<38)`, replay heap `[1<<38, 1<<39)`, kernel keeps `>= 1<<39` (`nvkmd_nouveau.h:39-43`, `winsys/nouveau_device.h:17`) | `va_start`, `va_end` |
| `dev.alloc_mem(size, align, LOCAL/GART/VRAM, CAN_MAP, SHARED)` | GEM object | any size (image and buffer memory, hundreds of MiB) |
| `dev.alloc_tiled_mem` | GEM object with PTE kind and tile mode | only if `has_alloc_tiled`; we report false |
| `mem.map / unmap / overmap` | `mmap` of the object, optional fixed address | a stable CPU pointer for the object's whole life; we report `has_map_fixed = false`, `has_overmap = false` |
| `mem.export_dma_buf`, `dev.import_dma_buf` | PRIME | only if `has_dma_buf`; we report false until presentation needs sharing |
| `dev.alloc_va(flags, pte_kind, size, align, fixed)` | picks the address in user space; `SPARSE` ranges are told to the kernel (`VM_BIND` map with sparse flag, `nvkmd_nouveau_va.c`) | sparse range = unbacked reads return zero, no fault |
| `va.bind_mem / unbind` | synchronous `DRM_NOUVEAU_VM_BIND` | page granular, any offset inside the object |
| `create_ctx(engines)` | exec context = one channel + one private syncobj; `BIND` context = no channel, queued async `VM_BIND` (`nvkmd_nouveau_ctx.c`) | stock device makes three: upload (COPY), queue (COPY\|3D\|COMPUTE = 0x15), sparse (BIND) |
| `ctx.exec(n × {va, size, no_prefetch})` | queues GPFIFO entries; `size < 1<<23`, 4-byte aligned | arbitrary pushbuffers that live in the client's own objects |
| `ctx.wait(syncs)`, `ctx.signal(syncs)`, `ctx.flush`, `ctx.sync` | waits and signals travel with the same `DRM_NOUVEAU_EXEC` / `VM_BIND` request; `sync` blocks until the channel is idle and then reports device loss | ordering between contexts through sync objects; binary and timeline points |
| `dev.get_gpu_timestamp` | NVIF PTIMER read | calibrated timestamps only |
| sync type | `vk_drm_syncobj` (binary + timeline, CPU wait, wait-any, wait-for-submit) | one long-lived timeline starting at 0 for the upload queue (`nvk_upload_queue.c:77-80`) |

So five things are needed: device facts, memory, GPU address space, ordered execution, and sync points.

## 2. Proposed shape, using what a single address space gives us

The v2 wire (three words per call, one 4 KiB staging page, six objects of at most 128 KiB,
a 2 MiB window, one submit per context) was right for the add-one stage and cannot carry a
Vulkan device: device creation alone needs 236 to 248 KiB live in six objects
(`ports/mesa-nvk/DEVICE_ADMISSION.md`), and any real program allocates hundreds of MiB and
submits thousands of pushes per second. Proposal, in the order I would like your verdict:

**A. Memory comes from the program, not from a copy channel.** A mappable NVK object is
ordinary program memory, page aligned, allocated by the back end. The service pins it and
lends it to the GPU's IOMMU domain (the Files direct-read path already does this:
`sex_pdx::dma_lend::lend_client`, with `iommu::end_client` pointing a dead client's pages at a
sink page). The GPU sees it as system memory (GART placement). `map` is then free: the pointer
is the allocation itself, with no service call, no staging, no copy. `NVKMD_MEM_LOCAL` means
"as local as possible" (`nvkmd.h`), so stage 1 may place every object in system memory and
still be correct. Real VRAM placement (render targets, textures; CPU access through a lent
BAR1 window or not at all) is a later stage and a performance matter, not a correctness one.
Wire: `MemPin(context, va, bytes) -> object handle`, `MemUnpin(handle)` (refused while bound or
referenced by unfinished work). Question for you and the kernel thread: can `lend_client`
be used by PD 53 for a caller it is `watch`ing, with loans far above today's sizes
(target: 1 GiB per program at first)?

**B. One shared command page pair per context instead of one message per operation.**
At open the service lends the program (kernel `app_lifecycle::lend`) a small fixed set of
pages it owns: a request ring the program writes, and a status page only the service writes.
Ring records are fixed size and carry everything Nouveau's two ioctls carry: `Exec{va, bytes,
no_prefetch}`, `Bind{gpu_va, handle, offset, bytes, pte_kind}`, `Unbind{gpu_va, bytes}`,
`Sparse{gpu_va, bytes, on}`, `Wait{sync, point}`, `Signal{sync, point}`. One PDX message
(`Kick`) is sent only when the service's "awake" flag in the status page is clear, so a busy
queue costs no IPC at all per submit. The service copies each record once before validating
it, as v2 already does for the 168-byte record. This replaces submit v2's "one record at
point 1" rule with ordinary monotonic points and removes the need for one reply word per call.
Today's 16-page loan limit per run (`app_lifecycle::LOANS`) is enough: 3 contexts × 2 pages + 1.

**C. Sync points are numbers in the status page.** Each context has a few timelines; the
service raises `completed[timeline]` in the status page when the GPU has passed the matching
semaphore release. A Mesa `vk_sync_type` on top reads that word for "is it done" with no call
at all. A blocking wait first spins briefly, then sends `WaitPoint(timeline, point)` whose
reply is held until the point passes or the epoch is lost (this is where your MSI fence
interrupt work pays off; polling works meanwhile). Binary syncs are timelines used once.
Device loss = epoch word in the status page changes; every wait then returns
`VK_ERROR_DEVICE_LOST`.

**D. The program chooses GPU addresses, the service owns the page tables.** As on Linux,
the back end runs `util_vma_heap` itself. The service reports the usable range at open and
the holes it keeps (today: command/scratch/GR buffers below `0x02000000` upward, the R535
reserved PDE `[0x1_0000_0000, 0x1_2000_0000)`). Mesa asks for at least 4 GiB and expects
`[4096, 1<<38)`; any range of 4 GiB or more with explicit holes works, bigger is better for
sparse buffers. One GPU address space per device (all three contexts share it), which v2
already requires.

**E. Device facts.** Codex's `DEVICE_INFO_V2.md` codec covers what `nv_device_info` needs;
the service must answer it from real GSP data (class list, GR info for GPC/TPC counts).
Capability selectors 1 to 5 stay zero until A to D work, exactly as today, so discovery
cannot open early.

**F. Lifetime.** Unchanged in spirit from the owner-exit contract: `watch` at open; on
exit the kernel takes back the lent pages and unpins program memory to the sink page, the
service retires channels and keeps GPU mappings quarantined until idle or reset. Dormant GPU
(hybrid graphics): `Open` may answer "asleep"; the back end asks the power broker and
retries, and reports no device if the user's choice for this app is Intel.

## 3. Stages and what each needs from the service

| Stage | Mesa side (this thread) | Service side (RTX thread) | Proof |
| --- | --- | --- | --- |
| N0 | Mesa NVK + NAK + Vulkan runtime cross-built in CI from Codex's pilot; back end compiled against a host model of this contract with tests | none | CI |
| N1 | `vkCreateDevice` succeeds: pdev from device info v2, memory, VA, three contexts, init push submitted and waited | E, A (≥ 256 KiB), B (Exec, Bind, Signal), C, D (≥ 4 GiB) | x17, one program in /bin |
| N2 | the add-one compute shader through real `vkCreateComputePipelines` + dispatch + readback | A at MiB scale; QMD and shader heaps GPU read/write | x17 |
| N3 | off-screen triangle, read back and checked | 3D class state the init push sets; nothing new on the wire | x17 |
| N4 | window: WSI through Display (staging copy first, per presentation contract v1; shared scanout with hybrid H4 later) | none beyond N3 | x17, eyes once |
| N5 | speed: VRAM placement, BAR1 mapping, interrupt waits, many programs | VRAM allocator, quotas | x17 numbers vs Linux |

## 4. What I need back

1. Verdict on A (pinned program memory as the object model) and B (shared ring) or your
   counter-shape; I will code the back end against whatever we agree, starting with a host model.
2. The usable GPU VA range and holes the service can offer for one device.
3. Whether one channel can serve COPY|3D|COMPUTE (0x15) as Nouveau's does (subchannels on one
   GPFIFO), and whether the upload context can be a second channel in the same address space.
4. Kernel asks you see in this (I count two: `lend_client` for a watched caller at GiB scale,
   and nothing else); I will write them up for the kernel train once you agree.

## 5. Agreed 2026-12-05 (RTX driver thread, 20:29Z)

A to D are agreed with these conditions, which are now part of the contract:

- **Memory.** GPU PTEs for pinned program pages are SYSTEM_COHERENT (snooped, no flush), writable only where Mesa asks. The kernel refuses to free or remap a pinned page and points it at the sink page when the run ends.
- **Kick race.** The program writes its record, then a release fence, then reads "awake". The service clears "awake" and then checks the ring head again before it sleeps.
- **Trust.** The service copies each record once. A pushbuffer can write any address in its own GPU address space, so isolation is **one GPU address space per program**. After each Exec the service appends its own semaphore release into a page that is not mapped in the program's GPU address space, and decides unpin and retire only from that. The `completed[]` words the program reads may be GPU semaphore releases into the status page, used for the program's own waits only.
- **GPU addresses.** Offered now: `[0x1_2000_0000, 1<<38)` (about 251 GiB). Later also `[0x0200_0000, 0x1_0000_0000)`, once the diagnostic command, scratch and GR windows move into the service's reserved area. Holes: below `0x0200_0000` and the R535 reserved PDE `[0x1_0000_0000, 0x1_2000_0000)`. Replay heap `[1<<38, 1<<39)` as Mesa expects. The address space limit today is `1<<40`.
- **Channels.** One C56F channel with C597, C7C0 and C7B5 objects, as Nouveau does, is right in principle but has not run on the x17 (only separate compute, graphics and copy channels have). That is the RTX thread's next proof. The upload context is a second channel in the same address space.
- **Kernel asks** (this thread writes them up for the kernel train): `lend_client` for a watched caller at GiB scale (IOMMU table frames: 572 of 1024 used at boot, 1 GiB of 4 KiB pages needs about 512 more, so raise the cap or lend 2 MiB pages), and pins that survive the holder's run.
