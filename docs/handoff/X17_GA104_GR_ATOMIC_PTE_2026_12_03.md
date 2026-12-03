# GA104 GR context PTE atomic-disable bit

After v161 still returned `NV_ERR_INVALID_ARGUMENT` for golden `GPU_PROMOTE_CTX`, the GP100 page-table source exposed another exact mismatch. Nouveau R535 maps GR context buffers through `r535_gr_promote_ctx` with `.priv=1` and optional `.ro`; `gp100_vmm_valid` begins with `map->type=0` and adds valid, aperture, volatility, privilege, read-only, and kind bits. It does **not** set bit 7. SexOS's `gr_vm` had reused `pte::copy_leaf`, which unconditionally sets bit 7 (`ATOMIC_DISABLE`) for CE copy pages. v161 added privilege bit 5 but retained bit 7, so its result did not test the complete Nouveau GR leaf encoding.

The new `pte::gr_context_leaf` encodes local-video GR leaves with valid, privileged, optional read-only, and physical-address bits, leaving bit 7 clear. `gr_vm` uses it only for explicitly privileged local-video context spans; the coherent command pages and CE copy PTE path remain separate. A host test checks bit 7 is clear on GR leaves and remains under the established copy mapping for coherent pages. Library tests and the no_std golden diagnostic check pass. **No x17 result yet**; golden promotion could still reject for entry order, VA placement, or another mapping precondition.

Source: [Nouveau R535 GR mapping](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/gr/r535.c#L1458-L1485) and [GP100 PTE type construction](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/vmmgp100.c#L401-L481).

## v162 offline preflight

The signed v162 update image at `/tmp/sexos-handoff-20261130/x17-v162-gr-atomic-pte/sexos-boot.img` was overlaid on the accepted v161 parent. Its SHA-256 is `6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778` (34,603,008 bytes). `sexos-release verify` passed. A QEMU q35 UEFI boot of this exact image produced one display heartbeat and zero `PANIC:` lines during the bounded smoke window; this checks the image's bootability, not GA104 behavior. The full QEMU serial log is local at `/tmp/sexos-handoff-20261130/x17-v162-gr-atomic-pte/qemu-uefi.log`. The update has not been pushed to the x17 yet.
