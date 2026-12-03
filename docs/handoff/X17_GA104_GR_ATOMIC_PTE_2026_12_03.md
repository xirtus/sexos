# GA104 GR context PTE atomic-disable bit

After v161 still returned `NV_ERR_INVALID_ARGUMENT` for golden `GPU_PROMOTE_CTX`, the GP100 page-table source exposed another exact mismatch. Nouveau R535 maps GR context buffers through `r535_gr_promote_ctx` with `.priv=1` and optional `.ro`; `gp100_vmm_valid` begins with `map->type=0` and adds valid, aperture, volatility, privilege, read-only, and kind bits. It does **not** set bit 7. SexOS's `gr_vm` had reused `pte::copy_leaf`, which unconditionally sets bit 7 (`ATOMIC_DISABLE`) for CE copy pages. v161 added privilege bit 5 but retained bit 7, so its result did not test the complete Nouveau GR leaf encoding.

The new `pte::gr_context_leaf` encodes local-video GR leaves with valid, privileged, optional read-only, and physical-address bits, leaving bit 7 clear. `gr_vm` uses it only for explicitly privileged local-video context spans; the coherent command pages and CE copy PTE path remain separate. A host test checks bit 7 is clear on GR leaves and remains under the established copy mapping for coherent pages. Library tests and the no_std golden diagnostic check pass.

Source: [Nouveau R535 GR mapping](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/gr/r535.c#L1458-L1485) and [GP100 PTE type construction](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/vmmgp100.c#L401-L481).

## v162 offline preflight

The signed v162 update image at `/tmp/sexos-handoff-20261130/x17-v162-gr-atomic-pte/sexos-boot.img` was overlaid on the accepted v161 parent. Its SHA-256 is `6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778` (34,603,008 bytes). `sexos-release verify` passed. A QEMU q35 UEFI boot of this exact image produced one display heartbeat and zero `PANIC:` lines during the bounded smoke window; this checks the image's bootability, not GA104 behavior. The full QEMU serial log is local at `/tmp/sexos-handoff-20261130/x17-v162-gr-atomic-pte/qemu-uefi.log`.

## v162 x17 result

The x17 accepted v162 in slot A, then ran one explicitly selected NVIDIA entry. R535 booted (`[nvidia.gsp.ready]`), the flush-page readback matched, RTX VT-d sample had `drained=0 zero=0 overflow=Some(0)`, and GR class/context preflight succeeded. The driver reserved and initialized the golden context, attached its VAS, and allocated C56F with R535 status zero. Its 560-byte `GPU_PROMOTE_CTX` request had SHA-256 `21d85f4c21108ddb295ecd70fd09f2c0890ce992f977e442005c197aba6acce5`, identical to the v160 request despite the PTE changes. R535 still returned RM status **31** (`NV_ERR_INVALID_ARGUMENT`); backing was retained and there was no C797 or GPFIFO submission. Clearing PTE bit 7 was **not sufficient**. The next step is to capture Nouveau's successful nine-entry golden request/reply and compare the address, entry order, flags, and mapping prerequisites before another field change.

Selected hardware lines: [x17_v162_gr_atomic_pte.txt](data/x17_v162_gr_atomic_pte.txt), SHA-256 `99c331671b5982a2984b27c62eeca440a0fbd602bf04554cfcdc7a894ac26ab1`. Full Mac Tether log: `sexwork/tether/logs/session-20261203-022226.log`, SHA-256 `d0c27bbe595f3cff0fea08acb6f5402bc9b80292e70f539e68c2a6c90d69dc09`. A following normal-profile boot accepted v162 in slot A. This is a negative GR promotion result, not a GR execution result.
