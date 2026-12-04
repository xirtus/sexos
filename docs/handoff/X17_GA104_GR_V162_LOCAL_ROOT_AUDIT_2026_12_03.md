# v162 golden GR local-root audit

SexOS v162 attached a coherent-system root and submitted a 560-byte golden
`GPU_PROMOTE_CTX` request. R535 returned status 31. The request SHA-256 matches
v160 (`21d85f4c21108ddb295ecd70fd09f2c0890ce992f977e442005c197aba6acce5`).
The request also used the wrong KGR PAGEPOOL source (`0x12` rather than `0x0d`)
and emitted `[0,2,3,4,5,6,9,10,11]`, whereas Nouveau's source order and the
working v6 child trace place PAGEPOOL before PATCH (`[0,4,2,3,...]`). This is a
proven input mismatch, though it has not yet been shown to cause status 31.
The optional local-VRAM root diagnostic has **not** run on the x17. It stages
132 VRAM table pages, verifies each through PRAMIN, attaches the root, then
issues the unchanged promotion request. This isolates root aperture and
backing from promotion encoding, but a pass or failure would not explain every
difference from Nouveau's VAS setup.

## R535 source comparison

Nouveau v6.13 `r535_mmu_promote_vmm` constructs a new RM client/device for
each VMM, allocates `FERMI_VASPACE_A` under it, and sends
`COPY_SERVER_RESERVED_PDES` (`0x90f10106`) on that VAS. Its root and child
directory descriptions use aperture 1, local VRAM. Then `r535_gr_oneinit`
allocates the privileged golden C56F under that VMM's RM device and
`r535_gr_promote_ctx` controls the VMM's subdevice. SexOS uses its existing
shared RM client/device, attaches an external root with
`SET_PAGE_DIRECTORY` (`0x00801813`), and controls that client's subdevice.
The local-root feature corrects the root aperture difference only; it does
not reproduce the separate client/device or reserved-PDE copy control.
Whether those differences explain status 31 is unknown.

The v8 Void capture filter records disarmed R535 controls `0x2080012b`
(promotion) and `0x90f10106` (reserved PDE copy). It does not record the
preceding VAS or C56F allocation RPCs. Do not infer their exact handles,
parameters, or successful pairing from a promotion request alone.

## Evidence gate before another change

1. Require lossless v8 `boot.bin`, a zero-status nine-entry golden
   promotion request/reply, and the matching golden VAS reserved-PDE control.
   An eight-entry child promotion does not satisfy this gate.
2. Compare the exact 560-byte ABI field layout and entry order with v162.
   Normalize client/channel handles and physical/GPU virtual addresses;
   compare their allocation bounds, alignment, mapping policy and entry
   relationships separately. Different address values alone are expected.
3. If v8 shows a structural mismatch, change one proven field at a time.
   If the request matches structurally, compare the VAS object tree and
   root-attach path next. A later narrow allocation capture may be needed.

The Void v8 branch already provides `extract_promotion.py`, `extract_vas.py`,
and `compare_sexos_log.py`; avoid creating a duplicate decoder. Their strict
snapshot loss checks and full-row requirement should remain enabled.

Primary sources: [Nouveau R535 VAS promotion](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/r535.c#L27-L83),
[Nouveau golden GR setup](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/gr/r535.c#L121-L195),
[NVIDIA R535 promotion ABI](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/ctrl/ctrl2080/ctrl2080gpu.h#L795-L895).
