# NVK v2: trusted owner-exit watch and staging-grant gate

Status: source audit and proposed acceptance contract, 2026-12-04. No kernel implementation or x17 test is claimed here. This is a generic task-lifecycle mechanism for any service that retains a caller's resources; GPU-specific retirement stays in `sexgpu-nv`.

## Current routes and gap

| Source | What it actually does | Why it cannot yet close an NVK owner |
| --- | --- | --- |
| `kernel/src/task_exit.rs:1-18,21-35,69-114` | Scans task exits and sends kernel-origin `OP_TASK_EXIT` to two immutable BOOT pager watches after the exact main task reaches `exited`, `Dead`, and no core ownership. | Watch capacity and recipients are fixed at boot; PD 53 cannot enroll each native NVK caller. A delivered hint is not cleanup authority. |
| `kernel/src/app_resources.rs:11-15,118-145,267-280,831-890` | Gives five fixed app service holders Shell, Display, Files, Net, Bell and the pager lifecycle notices. It validates main, trampoline, and workers; retries full inboxes with backoff until holder ACK. | GPU is not in `services:[u32;5]`; this table covers catalog apps, not arbitrary callers of the GPU service. |
| `kernel/src/ipc_v2/syscall.rs:161-189` | Detaches an exited task from IPC waits and wakes blocked reply callers. | No notice to resource holders. |
| `kernel/src/program_records.rs:315-333` | Reaps a dead record, frees pages, and clears its inbox. | No GPU notification before freeing/reusing the record. The monotonic task IDs at `:58,232` help distinguish runs but do not revoke a live resource. |
| `kernel/src/init.rs:1028-1033` | Grants the NVIDIA sweep Domain route to Spindle targets. | This is not a native NVK app route or an owner-exit subscription. |
| `kernel/src/service_restart.rs:227-246` and `crates/sex-pdx/src/crash_log.rs:337` | Report held service peer restart state. | Peer state is not per-caller task death. |
| `servers/sexgpu-nv/src/nvk_resource_v2_inbox.rs:87-101,212-231` | Defines a backend staging revoke and a model-only `unsafe owner_exited(owner)` path that quarantines the engine and revokes the CPU staging grant. | Its safety comment requires trusted delivery before identity reuse; no kernel route supplies that event. A client message or numeric token is not proof of exit. |

## Minimal generic kernel contract

1. **Enroll:** At the first authenticated resource open, the holder requests a bounded watch for the *actual IPC caller task*. The kernel checks the holder's authority and the caller's live state and atomically records `(caller PD, task identity, kernel-issued incarnation, holder PD)`. A dead caller cannot be enrolled; an exit racing enrollment either fails the open or leaves a watch that will deliver. The watch must not be registerable for an arbitrary third-party task by client-supplied numbers. Return a watch handle so the holder can retire it after verified cleanup. Quota exhaustion must fail closed.
2. **Publish:** Once that exact task is `exited`, `Phase::Dead`, and `owner_core=None`, and any shared-memory trampoline/workers are quiescent, the kernel sends an authenticated kernel-origin notice containing the watch handle and exact identity/incarnation. Keep the notice pending until acknowledged; retry a full inbox and duplicate delivery with bounded backoff. An IPC ACK or successful enqueue only proves delivery, never GPU retirement. Do not recycle the protected task/run memory while the watch's cleanup obligation is unresolved.
3. **Holder action:** PD 53 matches the notice to the open context and its GPU epoch, rejects further mutations/submits, and revokes the *original owner's CPU staging mapping*. It retains all GPFIFO, GPU page-table, IOMMU, and backing memory touched by potentially in-flight work. The service may release that backing only after a verified fence/channel idle, RM teardown, or reset proof; an uncertain timeout remains quarantined. A stale notice for an older incarnation must not close a new context.
4. **Acknowledge:** The holder uses its watch capability to ACK the exact watch and incarnation only after its obligations are satisfied or transferred to a durable quarantine record. ACK is idempotent; duplicates return the prior result. If PD 53 crashes before ACK, its device-domain restart/revoke path must preserve the unresolved old DMA quarantine until hardware quiescence is proven; kernel delivery must not treat a dead holder as successful retirement. The kernel may then release the old task/run identity according to the generic lifecycle policy.

The task incarnation and service context ID are distinct. NVK v2's 12-bit context `unique_id` must remain unused for the entire GPU epoch even after Close; it is not a task incarnation or a secret. Avoid task-ID, PD-ID, and GPU-epoch ABA at enrollment, notification, and ACK. Follow the existing kernel's exact pointer/state validation and `EXITS`-driven scan (`kernel/src/task_exit.rs:36-114`, `kernel/src/task_ownership.rs:13-15`) rather than trusting a userspace exit flag.

## Related memory-grant gate

`crates/sex-pdx/src/lib.rs:899-947` declares `SYS_GRANT_MEM_LEND=50` and `SYS_MAP_MEM_LEND=51` wrappers, but the kernel has no matching syscall implementation in `kernel/src`. They are not a usable runtime CPU staging grant/revoke path today. `crates/sex-pdx/src/memory_region.rs` exposes boot-time region grants; `crates/sex-pdx/src/dma_lend.rs:129` and `kernel/src/iommu.rs:977-1054` implement *device DMA* loans, not CPU-to-CPU staging sharing. In particular, `iommu::end_client` remaps a dead client's outstanding device addresses to a sink page and invalidates the domain; that is a useful generic quarantine precedent, not proof that NVK's staging or GPU mappings have retired. Implement and test bounded CPU grant/map/revoke with owner-incarnation binding before exposing NVK v2 staging to native callers.

## Acceptance gates

- Source tests cover exit immediately before and after enrollment, task death before Open reply, full inbox/retry, duplicate notice and ACK, holder crash/restart, stale notice after task/PD reuse, and two contexts with the same numeric client token in different GPU epochs.
- A native caller cannot forge an owner-exit notice or ACK another holder's watch; a caller cannot enroll a third-party victim. Tests validate the kernel-origin sender and exact incarnation at the service boundary.
- A dead owner cannot mutate its old context, reuse its old staging page, or access a new owner's mapping. Revoke is visible on both CPUs before memory reuse.
- Inject an in-flight fence timeout: the notice may stop new work, but DMA/GPU backing stays pinned; only verified idle/teardown/reset allows release. Repeat with PD 53 crashing between notice and ACK, and with the old device DMA domain revoked.
- A successful happy-path native NVK open, upload, submit, wait, close, and owner exit leaves zero outstanding watches/grants; counts and epoch/identity appear in receipts. Keep `kernel/src` generic per the half-kernel plan; classify RM, channel, and memory policy in Satin/`sexgpu-nv`.
