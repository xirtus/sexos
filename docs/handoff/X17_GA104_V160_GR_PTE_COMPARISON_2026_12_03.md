# x17 v160 GR promotion: one-variable PTE candidate

The v160 `hw nvidia.gr.golden` log contains all 560 outgoing
`NV2080_CTRL_GPU_PROMOTE_CTX_PARAMS` bytes in 35 contiguous rows. The R535
control returned status 31 (`NV_ERR_INVALID_ARGUMENT`). The request decodes
to engine 1, client `0xc1d00001`, channel `0xf1f00000`, nine entries with IDs
`[0,2,3,4,5,6,9,10,11]`. No malformed padding or entry field was found.

Void v6 includes three successful R535 child promotions of 560-byte params,
each with eight entries and IDs `[0,4,2,3,5,6,9,10]`. This is a child vs.
golden comparison, so it does not prove that SexOS's golden ID order is valid.
The v160 address range (`0x02000000...`) also differs from Void's child range
(`0x8020...`). Both remain open questions if the PTE correction is rejected.

Nouveau v6.13's `r535_gr_promote_ctx` maps each promoted context buffer with
`.priv = 1`. Its GP100 VMM implementation translates that to small-page PTE
bit 5. SexOS's `gr_vm` previously generated every leaf with `pte::copy_leaf`,
which always leaves bit 5 clear. The v161 candidate sets bit 5 only for
explicitly privileged local-video GR context spans. Golden mappings request
that flag. The copy/sysmem PTE encoder and all other request fields stay the
same. This is a source-backed correction, **not a proven explanation** of RM
status 31 until an x17 run confirms the result.

References:

- [Nouveau R535 promotion](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/gr/r535.c#L121-L195)
- [Nouveau GP100 VMM PTE privilege bit](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/vmmgp100.c#L395-L449)
- [NVIDIA R535 promotion ABI](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/ctrl/ctrl2080/ctrl2080gpu.h#L795-L895)
