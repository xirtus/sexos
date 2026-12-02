# x17 GA104 CE2 group-0 VFN arm experiment (host staged)

## Register evidence

NVIDIA's published [R535 TU102 `dev_vm.h`](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/inc/swref/published/turing/tu102/dev_vm.h#L25-L88)
defines `CPU_INTR_TOP_EN_SET` at VFN `+0x1608` and `TOP_EN_CLEAR` at
`+0x1610` with one enable/disable bit per `SUBTREE(i)`. The leaf register
families separately provide enable-set (`+0x1200`), enable-clear (`+0x1400`),
and raw/reset (`+0x1000`) fields. Thus, for this documented VFN layout, a
write of `0x1` to `TOP_EN_SET` targets subtree 0; `0xf` targets 0–3.

Nouveau v6.13's [GA100 VFN](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/vfn/ga100.c#L31-L54)
uses the [TU102 VFN interrupt operations](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/vfn/tu102.c#L30-L91)
for R535, and those operations write `0xf` when managing the entire VFN.
SexOS previously copied that all-group value. The R535 header and Nouveau
reuse support a **group-0-only hypothesis** for GA104, but there is no
physical GA104 receipt yet proving that `0x1` isolates its top group or
revealing the current leaf allow-mask state. The experiment must stop if the
first post-rearm read contradicts the hypothesis.

## Opt-in one-shot probe

The new `diagnostic-ce2-irq-group0-arm` feature depends on the existing
masked-arm diagnostic and remains off in normal builds. It permits only the
exact v119 x17 off-group baseline: VFN top zero; raw leaves
`[0,0,0,0,0x08000000,0x1ee,0x4,0]`; Falcon status `0x40` and mask
`0x1049042`; GSP stall vector 155; CE2 nonstall vector 7. Two snapshots
250 ms apart, followed by a third immediately before arming, must match.
The one-vector plain MSI lease is masked and has no pending bit. Any other
value stops before VFN writes or copy publication.

The probe allows only CE2 leaf 0 bit 7, then writes `0x1` to VFN top
enable-set. It immediately reads the top, all raw leaves, and Falcon state.
If any off-group bit changes or top becomes nonzero before copy publication,
it stops. Otherwise it submits one known 64-byte CE2 VRAM round trip with
the nonblocking method bit and bounded 2-second fence wait. After verified
data, guards, and fence, the read-only result gate requires top `0x1`, raw
leaf 0 `0x80`, and unchanged off-group/Falcon state. PCI pending must remain
zero. The experiment does not acknowledge any VFN leaf, GSP message, or
unknown vector, and it never unmasks PCI MSI. It cannot demonstrate CPU
interrupt delivery or interrupt-driven completion.

After any arm attempt, including MMIO ambiguity, timeout, or success, cleanup
clears only group 0 (`TOP_EN_CLEAR=0x1`) and blocks only the CE2 leaf allow
bit. Groups 1–3 retain their existing top-enable state. It does not reset
raw leaves or touch GSP Falcon cause. The existing diagnostic
retains DMA backing on failure; any raw CE2 bit left after the fence requires
a new GPU epoch for another attempt. If group 2/3 unexpectedly routes, the
safe disposition is a GPU reset or fresh boot, not an acknowledgment of
unknown bits.

Host checks: `cargo test -p sex-gpu-nv masked_ce2_arm --lib` and
`cargo check --locked -p sexgpu-nv --features diagnostic-ce2-irq-group0-arm --target x86_64-unknown-none`.
No x17 deployment was performed for this source review.
