# x17 v288: fresh R535 VAS readback and next GR gate

The v288 NVIDIA boot reached a fresh RM client/device/subdevice and a
`FERMI_VASPACE_A` GPU_NEW VAS. It physically verified all 132 local VRAM
table pages before and after a complete, correlated 208-byte
`COPY_SERVER_RESERVED_PDES` (`0x90f10106`) exchange with status zero. The
RTX VT-d counters stayed at zero. No GR channel or GPFIFO was submitted.

The observed PD1 entry 8 at physical `0x2101040` remained zero. **This is
expected for this handoff and does not show that the control failed.** The
entry covers the server-reserved 512 MiB range starting at GPU VA `0x100000000`.
SexOS deliberately leaves it empty before the call. In R535 OpenRM,
`gvaspaceCopyServerReservedPdes_IMPL` reserves the range, then adopts each
client-supplied directory with
`mmuWalkModifyLevelInstance(..., NV_FALSE, NV_FALSE, NV_FALSE)`.
The first two false arguments disable copying old entries and updating a
non-root parent PDE. The root case updates the VAS PDB, which is not a write
to this PD1 entry. Thus an unchanged private table image is compatible with
a successful root handoff. Any later RM mapping into this range would be a
different operation and needs its own observation.

The Void v8 oracle supports the control's overall shape: it captured three
complete successful local-VRAM VAS controls, including two with the golden
client ID. It does **not** uniquely join either same-client root to the
golden channel, and it does not dump the installed channel PDB or PTEs.
Consequently v288 proves the acknowledged VAS handoff and retained physical
table bytes, but does not prove a GR engine can walk the new VAS.

## Next bounded hardware gate

Use the existing `diagnostic-gr-golden-fresh-c56f` feature on a fresh GPU
epoch. It allocates only the privileged golden C56F channel under the same
fresh RM tree and VAS, records the complete channel allocation reply and
changed words, then parks with backing retained. It publishes no GPFIFO,
sends no schedule request, and does not promote or initialize C797. Require
the same v288 VAS receipt, a correlated status-zero channel reply, no GSP
fault, and zero RTX VT-d faults before considering the separate promotion
gate. A channel allocation reply alone does not verify the installed RAMIN
PDB; keep that qualification explicit in the receipt. Do not require PD1
entry 8 to become nonzero in this allocation-only test.

No new x17 diagnostic or GPU command is justified by the zero PD1 word.
The source-backed allocation-only feature already supplies the next bounded
receipt; the unproven PDB and GR memory walk remain a later hardware gate.

## Evidence and source

- Private x17 v288 log:
  `sexos/evidence/x17-ga104/2026-12-04-v288-gr-fresh-vas/native-live.log`
  in the private SexOS dotfiles evidence tree; `vas_plan` at line 5081,
  before-control receipt at 5092, full control rows at 5094–5121,
  after-control receipt at 5130. Do not publish the raw log.
- SexOS source: `crates/sex-gpu-nv/src/gr_vm.rs` constructs the zero reserved
  entry and verifies the physical table image; `servers/sexgpu-nv/src/graphics_fresh_vas.rs`
  records v288 and implements the allocation-only next gate.
- [NVIDIA R535 VAS control](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/nvidia/src/kernel/mem_mgr/gpu_vaspace.c#L4402-L4517) and
  [walker replacement](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/nvidia/src/libraries/mmu/mmu_walk_migrate.c#L33-L153).
- [Nouveau v6.13 R535 VMM promotion](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/r535.c#L29-L88) and the
  [Void v8 physical oracle report](https://github.com/xirtus/sexos/blob/663a3f65f9108e70c6bb87ad58b71dccb27de410/docs/handoff/data/x17_r535_ventoy_v8/HARDWARE_RESULT_933018FB_2026_12_03.md).
