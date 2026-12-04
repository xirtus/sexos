# Fresh-child C7C0 first submission evidence

Source inspected at SexOS `b855bea462fac61e6cc16da2e5dbd95bfe289587`.
The physical oracle targets x17 GA104 `10de:24dd` with Nouveau 6.13.8,
GSP-RM 535.113.01 and Mesa NVK 25.0.3. The next SexOS submission gate is a
fresh-child **no-dispatch** control after a physical C7C0 ALLOC-only pass.
A shader dispatch also needs the paired workload capture below.

## What the captured versions establish

| Source | Evidence | Limit |
| --- | --- | --- |
| [v6 raw RM windows](X17_GA104_R535_CHILD_BIND_ORACLE_2026_12_03.md) | Committed `control.bin` and `copy.bin` have 202 records each with zero loss. The ordinary chain has C56F ALLOC (360-byte parameters), BIND (`01 00 00 00`), SCHEDULE (`01 00`), eight-entry PROMOTE_CTX (560-byte echo with inactive slot 8 ID 11), then C7C0 ALLOC (32-byte complete RM body and exact echo, status zero). The first C7C0 pair is at record offsets `0x2274/0x22cc`, on client `0xc1d00003`, parent `0xf1f00010`, object `0xbeff00c0`. | The workload verified a 4 KiB VRAM copy. These records establish the object lifecycle and wire shapes. They contain no joined shader push, QMD, or C7C0 fence/output witness. |
| [v7r3 physical copy receipt](data/x17_r535_ventoy_v7/HARDWARE_RESULT_A8966226_2026_12_03.md) | The captured CPU-side GPFIFO slot 6 on CHID 24 changed from 36 to 116 bytes at VA `274877513728`, high word `0x243f → 0x743f`. Runlist 0 records CHID/token pairs 16/16 and 24/24. | The report and recorder source are committed. The raw phase bundles are documented on Ventoy, outside this Git inventory. The former EXEC interposer was disabled after it broke NVK enumeration. The recorded ring words and text method dump leave the producer/EXEC join and physical engine unresolved. |
| [v8 pinned golden receipt](https://github.com/xirtus/sexos/blob/663a3f65f9108e70c6bb87ad58b71dccb27de410/docs/handoff/data/x17_r535_ventoy_v8/HARDWARE_RESULT_933018FB_2026_12_03.md) | Startup `boot.bin` SHA-256 `3697d734bdc9cdf456b119efbba991b758a290be916334515c8dc0a92ec8bdec` records a successful nine-entry golden PROMOTE_CTX pair at offsets 8550/9190 and three successful reserved-PDE exchanges. | The PR commit contains the receipt and extractors. The raw startup and phase bundles are documented on Ventoy. Two roots share the golden client and VAS handle, and the capture lacks the ALLOC/FREE chain to resolve their lifetimes. Both armed workloads were no-copy controls. [PR #1024 evidence discussion](https://github.com/xirtus/sexos/pull/1024) |

## Fresh SexOS path and first publication gap

`diagnostic-compute-gr-fresh-c7c0` reaches an acknowledged C7C0 ALLOC on
the retained fresh child's R535 local-directory VAS and parks after a clean
250 ms RM/VT-d window. The positive controls stop at separate earlier
boundaries. The committed source supplies no physical pass receipt for this
fresh-child C7C0 allocation. It polls no work-submit token and publishes no
command entry. [Fresh server path](../../servers/sexgpu-nv/src/graphics_fresh_vas.rs)

The separate, older C7C0 control builds one eight-dword packet containing
SET_OBJECT, INVALIDATE_SKED_CACHES and a flushed semaphore release. The
existing submission owner rejects a fresh child because
`submit_control` requires `self.vas.is_some()` (the legacy ExternalVas).
Fresh admission records `fresh_vas`, and fresh C56F allocation does not
record the boot path's `boot_control_route`. A later fresh publication
path must correlate its retained VAS, acknowledged channel/object and
reserved runlist/CHID to the exact USERD, command and DMA backing. The
boot v173 staged control is a separate host-verified image and supplies
no physical fresh-client proof. [Owner guards](../../crates/sex-gpu-nv/src/gr_channel_context.rs) · [v173 receipt](X17_GA104_C7C0_CONTROL_V173_2026_12_03.md)

For the first hardware publication, the smallest discriminating control is
one shader-free C7C0 packet after a qualified physical ALLOC-only pass.
Record the live fresh child and root, GR route, raw CHRAM, RM submit-token
reply, derived PF token and actual notification, zero starting USERD
GET/PUT and fence, exact push bytes and ring slot, PUT transition and
final GET/PUT, private fence word `0xc7c00001` and unchanged guard.
The known token fallback comes from CE2, so the fresh GR path needs its own
receipt. Require enabled/idle CHRAM, clean GSP/VT-d observations and one
bounded completion followed by the quiet window. An ambiguous result
parks with all backing held. [Control criteria and R535 token sources](X17_GA104_R535_COMPUTE_PACKET_GATE_2026_12_03.md)

## Smallest missing shader capture

Use the existing `compute_add_one` and `--no-dispatch` workloads on the
same pinned x86-64 Void/Artix capture build, with separately armed phases
and one render fd per phase. Build and verify exporter operation first.
Preserve the same executables, ICD, kernel/module, firmware and SPIR-V
hashes. Keep the upload and readback copies in both phases while changing
only the single 1×1×1 dispatch. The committed ARM64 ICD compile/load
receipt and synthetic joins establish host readiness only.
[Runner and exact workload](data/x17_r535_ventoy_gr/nvk_producer/README.md) · [Build provenance](data/x17_r535_ventoy_gr/nvk_producer/LINUX_BUILD_RECEIPT_2026_12_03.md)

1. Preserve actual program/entry VA, any code header, compiled ISA bytes,
   register/barrier/shared/local-memory metadata, full 256-byte QMD and its
   GPU VA, and each referenced CBUF/root byte range. Join the input/output
   descriptor bytes to actual mapped BOs and capture scratch VA, stride,
   size, occupancy and TPC count when scratch is used. The host-only SexOS
   root ABI and one 4 KiB scratch page have no dispatch witness. The
   current nonzero-scratch draft needs a 32 KiB-aligned stride times TPC
   count. [Owned pages](../../crates/sex-gpu-nv/src/compute_owned.rs) · [Draft limits](../../crates/sex-gpu-nv/src/compute_probe.rs)
2. Keep the raw C7C0 push from object binding through PCAS and the terminal
   semaphore. Join its byte range and ordered methods to the kernel-copied
   EXEC descriptor and the actual GPFIFO ring slot on the same channel and
   phase. Include USERD GET/PUT before and after, the live submit token,
   actual doorbell and raw CHRAM. Preserve the selected R535 ALLOC,
   BIND/SCHEDULE/PROMOTE and VAS ownership evidence, plus clean GSP and
   VT-d/IRQ observations separately from the producer/EXEC/ring decoder.
3. Save the initial and final 4 KiB pages, exact workload fence witness and
   both phase manifests with zero recorder loss. Check the control retains
   its sentinel and the one dispatch changes only the intended output
   (`0xdecafbad → 0xa5a55a5a` with input `0xa5a55a59`). The capture verifier checks the
   producer/EXEC/ring join and dispatch structure. The workload supplies
   fence wait and readback, and the verifier alone does not supply them.
   [Compute verifier](data/x17_r535_ventoy_gr/verify_compute_capture.py)

A first shader-enabled SexOS run requires both the physical fresh
no-dispatch control and this complete paired shader receipt. Compare
captured and emitted bytes with explicit handle/VA relocation, then require
the exact fence, output, unchanged canaries and clean fault window on the
owned SexOS mappings.

## Next gate after the physical shader-free results

The [v206 receipt](X17_GA104_GOLDEN_ROOT_FREE_V206_2026_12_03.md)
establishes golden-client retirement after C797 control. The v8 Linux
capture establishes startup promotion and VAS RPC shapes. Its workload
phases contain no shader dispatch. The [native x86 build and loader
receipts](GA104_NVK_NATIVE_X86_BUILD_2026_12_03.md) and [compiled QMD
comparison](X17_GA104_QMD_NVK_ALIGNMENT_2026_12_03.md) establish host
readiness. A physical paired C7C0 receipt is still required.

Run the existing [compute pair](data/x17_r535_ventoy_gr/README.md#paired-c7c0-control-and-dispatch-witness)
on the pinned x17 Linux boot. Preserve both phase directories and the
independent boot, loaded-module, firmware and fault/IRQ receipts. The pair
must join a single direct dispatch's push, launcher, full QMD, program and
root bytes to the same EXEC/GPFIFO descriptor, recorded VM_BINDs and
fenced staging readback. Control must retain output `0xdecafbad`;
dispatch must produce `0xa5a55a5a`; all other page bytes must match.

The first SexOS shader submission should keep the fresh GR owner's
verified channel, USERD, GPFIFO and token path. Treat the captured SM86
program, compiler metadata, root set-0 schema and storage descriptor as
a unit. The draft [SexOS root](../../crates/sex-gpu-nv/src/compute_owned.rs)
uses its own two-descriptor layout, while the NVK verifier traces a root
set-0 pointer to a storage-buffer descriptor for both words. Relocate
the captured code entry, QMD/CBUF and storage addresses into owned mappings
and compare all remaining bytes before publishing. Check any captured
scratch requirements against the available owned range. Require a
private exact fence, unchanged guard and the full expected output page
through the fault observation window. Reuse the proven retirement
sequence after completion.

## Fresh C7C0 USERD and CHRAM observation

After a physical v187 C7C0 ALLOC-only pass, the default-off
`diagnostic-compute-gr-fresh-userd` feature repeats the v187 sequence in a
fresh epoch. After its existing 250 ms clean window, it takes one volatile
GET/PUT sample from the same acknowledged child's retained coherent USERD
slot and one raw BAR0 CHRAM sample, then parks. USERD uses a 512-byte
channel slot `(CHID % 8) × 512`, with the C56F GET and PUT at slot offsets
`0x88` and `0x8c`. The driver checks the ALLOC route, reservation, fresh
client, promoted channel and C7C0 object receipt before accessing the
page. The terminal `[nvidia.compute.fresh_userd]` line records both
indices and raw CHRAM with `token_rpc=none backing=retained submission=none`.
The observation takes no additional RM RPC and writes no GPU MMIO,
USERD or GPFIFO. It reports raw values even if the slot is nonempty
or CHRAM is disabled. The reads are sequential observations, and they
do not establish installed PDB, sustained idleness or GPU execution.

The existing `channel_work_submit_token` helper sends function 76 control
`0xc36f0108` to the client-owned C56F, with one zero-initialized NvU32
input/output field. It requires a matching client, C56F parent handle
and command, status zero, a four-byte parameter size, and an exact
28-byte RM body. The v187 fresh branch logs post-allocation CHRAM and
stops before this RPC or a USERD sample. The legacy coherent-root control
logs the RM token attempt immediately before its publication path.
Both v6 raw RM windows have zero records for this command.

The pinned ABI describes an optional work-token notifier write when
the caller supplies an error context. The fresh child uses no such
notifier, but the GA100 GSP branch calls
`kfifoGenerateInternalWorkSubmitToken_HAL` before returning its token
value. This leaves side-effect-free behavior unproven. Nouveau's
independent PF doorbell derivation is `(runlist_id << 16) | chid`, and
the physical SexOS zero-token fallback receipt is from CE2.
A separate **no-submit token RPC** capture would
retain the same fresh child and record the fully correlated 28-byte
request/reply, raw token and route-derived candidate, paired CHRAM and
USERD observations, and RM/VT-d quiet window. The returned zero value or
a matching nonzero value would still leave physical GR notification and
fence completion to the one-entry no-dispatch control.
[R535 token ABI](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/ctrl/ctrlc36f.h#L127-L150) ·
[R535 GA100 token generator](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/nvidia/src/kernel/gpu/fifo/arch/ampere/kernel_fifo_ga100.c#L171-L256) ·
[Nouveau R535 PF token](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/fifo/r535.c#L43-L48) ·
[CE2 hardware receipt](X17_GA104_DOORBELL_V100_2026_12_01.md)

## Fresh no-submit token RPC checkpoint

Require a successful physical v188 observation before deploying the separate
default-off `diagnostic-compute-gr-fresh-token` feature. It repeats the
fresh-child lifecycle through C7C0 allocation and its clean quiet period.
It then checks RM/VT-d, confirms GET=PUT=0 and enabled, idle, fault-free
CHRAM on the same retained VAS/channel/object/route, and attempts one
`c36f0108` control. R535 may generate internal token state. The driver
submission path writes no GPFIFO ring, USERD PUT or doorbell and retains
all backing through the final park. GSP CPU-sequencer events can independently
write BAR0 during RM transport or event draining.

Preserve the `[nvidia.compute.fresh_token]` owner and initial state records,
the exact 28-byte prepared RM request, the returned RM body and separate
`token_result`, and the USERD and CHRAM samples taken immediately after
the RPC returns, before printing those records. Use direct serial or an
explicitly filtered UI or full crash-log capture that includes
`[nvidia.compute.*]`. Ordinary Spindle `hw` echo omits those tags,
`hw TEXT` does not emit a serial echo, and `hw save` exports only the
newest whole-log tail. Confirm the exported log contains the full
attempt. For each body, `token_body` gives the byte count, row count
and completeness.
Reconstruct `token_body_row` records in contiguous offset order and verify
the SHA-256 in `token_body_sha`. The digest also distinguishes a complete
empty RM body from a missing one. The transport validates its
own envelope and can return an error without exposing an RM body. The
diagnostic records the observed body length and omits bytes for bodies
larger than the bounded 28-byte capture. A prepared request marker alone
does not prove enqueue. A correlated status-zero reply provides the raw
token, and the separately logged PF candidate uses the reserved runlist
and CHID. The runlist bound follows PF doorbell bits 22:16. Zero is
preserved as zero. After a correlated success, a conflicting nonzero
token emits `phase=token_conflict` with both numeric values and still
collects the bounded post-RPC RM/VT-d quiet window. A clean window ends
at `phase=token_conflict_park`. A fault or uncertain transport parks on
the applicable error path, with no additional draining after an
uncertain RPC return. Changed queue state also parks the epoch.
[NVIDIA GA100 PF doorbell register](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/inc/swref/published/ampere/ga100/dev_ctrl.h#L24-L25)

Require the same child identity, exact 28-byte correlated RM reply, token
zero or equal to the PF candidate, enabled idle CHRAM and GET=PUT=0 in both
samples, then a 250 ms clean RM/VT-d window and the terminal
`backing=retained submission=none`. These observations leave actual
doorbell notification, engine execution and completion unverified.

## Fresh-child shader-free control draft

The default-off `diagnostic-compute-gr-fresh-control` feature extends the
verified token exchange with a single no-dispatch packet. **Require the
physical v189 pass before deploying the host-staged control.** The draft
reuses the legacy eight-dword packet and makes no shader or QMD submission.
The current x17 evidence includes no physical fresh-child publication.

The fresh path checks the original retained VAS client, handle and handoff
root, the C56F allocation route and CHID, the promoted channel and the
C7C0 object before publication. The fresh VAS maps the owned coherent
command pages. Page 5 contains the push, page 6 the fence and guard, and page
7 the C56F ring from the acknowledged allocation. The retained USERD
slot requires an initial GET=PUT=0. The same-boot correlated token must
equal the PF route-derived candidate or be zero, as in the v189 gate.
The zero-token PF route rule comes from Nouveau source and the earlier
CE2 receipt. Fresh GR notification still requires its own physical proof.

The eight-dword push selects C7C0 with the **class ID** and engine ID zero,
invalidates the scheduler cache, and performs a flushed one-word semaphore
release. Exact packet, GPFIFO length and guard bytes are pinned by the
host control fixture. Mesa 25.0.3 `nvk_cmd_dispatch.c` establishes the
class selector and scheduler invalidate behavior. R535 defines the
semaphore fields. [Mesa source archive](https://archive.mesa3d.org/mesa-25.0.3.tar.xz) ·
[NVIDIA R535 C7C0 methods](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/class/clc7c0.h) ·
[Nouveau PF token](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/fifo/r535.c#L43-L48)

Require `phase=control_published` with slot 0, the actual eight-byte
GPFIFO entry, `push_bytes=32`, PUT=1 and zero shader dispatches. Then require
GET=PUT=1, fence `0xc7c00001`, guard `0x513ba710`, and enabled, idle CHRAM
through a clean 250 ms RM/VT-d window before the one-second poll deadline.
The terminal fence receipt logs the raw USERD, fence, guard and CHRAM
values from the same poll that qualified completion. Synchronous event
handling can extend wall time.

A failure before an attempt records `submission=none`. An error from the
publication call can leave a live PUT or pending doorbell and records
`submission=uncertain`. After publication returns a control receipt,
controlled stops record `submission=control_published`. During a nested
GSP CPU-sequencer delay, the VT-d guard can park directly with
`[nvidia.compute.fresh_c56f] stopped waiting_for_rm` and `pool=retained`.
Use the preceding `phase=control_published` to establish publication for
that alternate fault terminal. Every stop retains the R535 VAS, RM tree,
USERD, command and context backing. Keep the token-only feature as an
independent parked boundary.
