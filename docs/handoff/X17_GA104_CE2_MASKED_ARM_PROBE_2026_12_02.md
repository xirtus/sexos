# x17 CE2 masked VFN arm probe (host staged)

## v116 hardware gate

The v116 x17 receipt observed two verified 64-byte CE2 VRAM round trips. During
the source probe, VFN leaf 0 changed from `0x0` to `0x80` (R535 CE2 nonstall
vector 7), while VFN top and PCI pending stayed zero. PCI MSI remained masked.
This demonstrates a raw CE2 source, not a routed interrupt or CPU delivery.
The raw bit was still set after the fence. There is no qualified acknowledgment
for that same GPU epoch, so the next arming experiment **requires a fresh GPU
epoch** and a clean read of all eight raw leaves.

## Opt-in implementation

`diagnostic-ce2-irq-masked-arm` depends on the existing source probe and is
off in normal builds. It runs **one** 64-byte copy pass in a fresh GPU epoch.
The original source-only feature retains its two-pass behavior. No leaf reset
is used to make a second arm pass possible. Before any VFN write, this pass requires the same verified R535 GA104
lease, CE2/runlist identity, one plain MSI vector, successful PCI mask request,
no PCI pending, VFN top zero, all eight raw VFN leaves zero, and no enabled GSP
Falcon cause. The copy's DMA backing remains pinned by the existing diagnostic
on every error. The copy fence and channel-stop checks retain their existing
2-second and quiet-period bounds.

After that gate, the probe writes only CE2 leaf 0 bit 7 to `VFN+0x1200`, then
rearms the four VFN top groups at `VFN+0x1608`. It snapshots top, raw CE2 leaf,
and PCI pending after submission and after the verified fence. Its caller
always writes `VFN+0x1610` to unarm top and `VFN+0x1400` with only bit 7 to
block CE2, including on timeout or an ambiguous result. It never resets a VFN
leaf bit, clears a GSP Falcon cause, calls the shared PF MSI dispatcher, or
unmasks PCI MSI. Thus this probe cannot claim CPU interrupt delivery. Any
remaining raw CE2 pending bit requires another fresh epoch.

The offsets and ordering follow [Nouveau v6.13 TU102 VFN](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/vfn/tu102.c#L30-L81)
and [Nouveau interrupt core](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/core/intr.c#L309-L334).
The existing [`Ga104PfDispatcher`](../../crates/sex-gpu-nv/src/interrupts/pf.rs)
handles validated delivered MSI sources but requires a serialized owner for
both GSP and CE2, as well as a verified CE2 fence before acknowledgment. Those
ownership conditions are not established for live MSI delivery here, so it is
deliberately not invoked.

## Hardware acceptance gate

On a fresh boot, require a clean all-leaf baseline. For the sole armed pass,
require a verified data/fence/guard result and a routed VFN top group 0 with
only raw CE2 bit 7. PCI pending should remain zero because MSI is masked. Any
other raw leaf or Falcon cause, unreadable register, copy timeout, PCI pending,
or failed stop/idle check fails the probe and keeps backing pinned. Only a
separate later experiment with exclusive shared-PF ownership should test
acknowledgment and CPU interrupt delivery.

Host checks: `cargo test -p sex-gpu-nv masked_ce2_arm --lib` and
`cargo check --locked -p sexgpu-nv --features diagnostic-ce2-irq-masked-arm --target x86_64-unknown-none`.

## v117 preflight veto and next read-only receipt

On a fresh v117 NVIDIA boot, CE2 vector 7 had `top=0`, `raw_leaf=0`, and no
routed pending bit before the one-pass experiment. The all-eight-leaf baseline
then returned `masked CE2 arm requires all raw VFN leaves clear`; no CE2 allow,
top rearm, or copy submission occurred. The retained pool and zero sampled
RTX VT-d faults leave the cause unresolved because v117 did not print the
dirty leaf index.

The next host-staged revision logs three short read-only lines before the
baseline veto: VFN top plus GSP Falcon status/mask/enabled cause and the
successful PCI MSI mask request plus pending bit, then raw leaves 0–3, then
raw leaves 4–7. It also prints the GSP stall and CE2 nonstall vectors from
the same R535 routing table. The PCI API confirms `irq_mask` succeeded but
does not expose a separate hardware mask readback; `pci_mask_request=ok`
states only that fact. Sampling does not reset, allow, block, or rearm any VFN
leaf. An unreadable register or any dirty leaf still stops before arming.

Earlier x17 R535 receipts repeatedly report GSP stall vector **155**, which
maps to raw leaf 4 bit 27 (`0x08000000`), with Falcon status `0x40` and an
enabled `0x40` message cause. Nouveau's [R535 GSP handler](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/r535.c#L3467-L3515)
handles that message cause separately from CE2. A v117 dirty leaf 4 bit 27
would therefore be consistent with GSP activity, but the present receipt
does **not** identify it. Other leaf values need their own routing-table
classification. None justifies clearing a GSP or unknown bit to force the
CE2 experiment through the gate.
