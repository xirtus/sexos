# x17 CE2 one-shot CPU MSI diagnostic (host staged)

## Physical prerequisite

The [v120 receipt](data/x17_v120_ce2_group0/irq.txt) twice showed a verified
64-byte CE2 VRAM copy with VFN group 0 routed (`top=0x1`, raw leaf 0 `0x80`),
PCI pending zero while masked, unchanged raw groups 2/3 and GSP Falcon state,
and zero sampled RTX VT-d faults. This establishes a GPU-side source and the
group-0 top gate. It does not establish CPU MSI delivery.

NVIDIA's [R535 VFN register header](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/inc/swref/published/turing/tu102/dev_vm.h#L25-L88)
defines separate per-subtree top enable set/clear and per-leaf allow/clear
registers. Nouveau's [GA100 VFN path](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/vfn/ga100.c#L31-L54)
uses the TU102 implementation. Nouveau's [shared IRQ service](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/core/intr.c#L145-L230)
unarms VFN before service and resets only a handler-owned leaf. SexOS uses
a more limited one-shot path and does not install a general shared-PF IRQ
handler. The unknown off-group raw vectors remain untouched.

## Isolation and sequence

`diagnostic-ce2-irq-msi` is a separate opt-in feature depending on the v120
group-0 probe. This standalone GPU-server build runs `sysmem_copy::run()`
then parks; it does not enter `serve_rm_events()` or `copy_sweep::serve()`.
Those loops call `device::irq_take()`, so this mutual exclusion is necessary:
the kernel's `OP_TAKE` atomically clears the PD-wide coalesced pending word.
The GPU lease has one plain MSI vector. The [SexOS device API](../../crates/sex-pdx/src/device.rs)
starts vectors masked and exposes `irq_unmask`, `irq_mask`, and `irq_take`;
the [kernel implementation](../../kernel/src/device_irq.rs) aims an unmasked
vector at the caller's core. No second consumer is active during this build.

The existing exact v119 raw/Falcon baseline, 250 ms repeat, third read,
GSP-155/CE2-7 routes, zero top and CE2 raw leaf, fault-free VT-d, and one
masked MSI lease remain mandatory. The group-0 allow/rearm is followed by a
full immediate read proving off-groups stable and top zero before copy.
The probe then drains a clean pending word, unmasks only PCI vector 0, checks
for a pre-copy notification, and submits one 64-byte copy. At the first
leased notification it masks PCI again; the fence may still be pending.
It waits at most 2 seconds for the established copy data/fence/guard check,
then at most 250 ms for a late notification. No notification, timeout,
extra PCI pending, changed off-group/Falcon state, or unrelated top bit stops
without acknowledgment.

Only if a delivered notification and verified fence coincide with top `0x1`,
raw CE2 `0x80`, and unchanged off-group/Falcon state does the helper write
`0x80` to VFN leaf 0 to acknowledge **CE2 only**. It reads that leaf back to
require bit 7 clear. It does not acknowledge GSP `0x40`, unknown raw vectors,
or any other VFN leaf; it never rearms top after the acknowledgment. The
outer scope masks PCI on every return after an unmask attempt, then clears
group-0 top enable and CE2 leaf allow. A post-cleanup read must show top and
CE2 raw leaf zero, no extra PCI pending bit, and the exact earlier
off-group/Falcon values on success. The fatal VT-d delay path also requests a
PCI mask before parking. Cleanup checks the PCI mask result before any
fallible post-cleanup MMIO read.
DMA backing remains retained on ambiguity.

## Limits and hardware acceptance

The code is host staged only. Kernel notification bits are coalesced, so one
bit proves at least one delivered CPU interrupt, not an exact interrupt count
or exclusive CE2 origin. The immediately prior clean intake, group-0-only
VFN gate, post-copy CE2 source, unchanged off-groups, and fence narrow the
attribution; the v121 physical receipt must verify them all. A masked PCI
configuration request has no independent readback in this API. If an unknown
source appears or cleanup cannot remask PCI, stop the diagnostic and use a
fresh GPU epoch; do not acknowledge unknown bits or repeat on retained DMA.

Host checks: `cargo test -p sex-gpu-nv ce2_msi_ack --lib` and
`cargo check --locked -p sexgpu-nv --features diagnostic-ce2-irq-msi --target x86_64-unknown-none`.
