# GA104 GSP HDMI SOR authority

The x17's signed GPU boot reported four raw words at BAR0
`0x688300 + 0x20 * sor` with owner bits outside its four present heads.
Those words were also present before GSP initialization. SexOS had used
them as a mandatory ownership veto in its staged HDMI acquisition and
post-commit source check, so the physical readback could never pass.

The [Linux 7.4 GA102 display source](https://github.com/torvalds/linux/blob/v7.4-rc4/drivers/gpu/drm/nouveau/nvkm/engine/disp/ga102.c)
selects a separate GSP display implementation. Its native path uses
`gv100_sor_state`, which reads the `0x680300` assembly or `0x688300` armed
bank; the GSP path does not install that native SOR state hook.
The [GV100 source](https://github.com/torvalds/linux/blob/v7.4-rc4/drivers/gpu/drm/nouveau/nvkm/engine/disp/gv100.c)
defines the read. The [R535 GSP display source](https://github.com/torvalds/linux/blob/v7.4-rc4/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/rm/r535/disp.c)
instead queries active displays and acquires a SOR through
`NV0073_CTRL_CMD_DFP_ASSIGN_SOR`. This source split explains why native
BAR0 values are unsuitable as the GSP route authority; it does not prove
what those raw x17 values represent internally.

`PreparedHdmi::acquire_tmds` now combines the hardware SOR *presence* mask,
caller-held exclusions, RM's stable active output inventory, and RM's saved
SOR map. It still rejects an occupied target head/display, unsupported
active resource, unavailable SOR, panel reservation, or RM refusal. The
post-commit `qualify_source` checks the same selected SOR against RM's
active route and saved map, then requires advancing RM scanlines. It no
longer treats native armed-bank, pad, or raster MMIO as a GSP ownership
attestation. The selected mode in that result is the mode submitted by
SexOS, not a measured pixel clock or proof of sink lock.

Host verification: the focused HDMI diagnostic passed with an intentionally
invalid `0x688320` readback, as did all 58 `sex-gpu-nv` boot tests and the
`sexgpu-nv` `x86_64-unknown-none` check with
`diagnostic-hdmi-rm-inventory`. No signed image was published for this
change. Native SexOS HDMI scanout and visible output remain unverified;
the live service still runs inventory rather than this staged display path.
