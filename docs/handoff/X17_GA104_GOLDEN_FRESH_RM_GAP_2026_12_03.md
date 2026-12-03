# Fresh R535 RM tree for the GA104 golden GR context

This audit is based on SexOS `b46bc135f`, its v159/v161 status-31 golden
promotion receipts, and Nouveau v6.13's R535 golden channel/VMM sequence. No
new x17 command or golden RM allocation is enabled here.

## Implementation update, Dec 3

PR #1020 now has host-side `RmTree`, `R535Vas`, an exact
`COPY_SERVER_RESERVED_PDES` codec, correlated VAS allocation replies, and
owner-parametric C56F/PROMOTE_CTX/C797 RM methods. `GoldenContext` can admit
an already correlated fresh VAS and use those methods without silently
falling back to the boot client. The existing diagnostic path still uses its
separate `ExternalVas` path. These are API and state-machine steps only: no
server path has yet staged the matching local page hierarchy, no fresh golden
channel has run on the x17, and the v8 physical oracle remains pending.
The `accept_fresh_vas` safety contract requires independently verified local
directory pages and privileged context mappings; a successful RM control
reply alone cannot prove them. Do not enable this lane based only on host
tests or the accepted v6 child-VAS fixture.

## The existing path and the source path

| Step | SexOS today | Nouveau R535 source |
| --- | --- | --- |
| RM client/device/subdevice | `Session::open_device` allocates one fixed `CLIENT/DEVICE/SUBDEVICE` at boot; golden uses it. | `r535_mmu_promote_vmm` calls `nvkm_gsp_client_device_ctor` for **each VMM**, producing a fresh client, device and subdevice. |
| VAS allocation | `ExternalVas::allocate` sends `FERMI_VASPACE_A` with bit 3 set in the 48-byte parameters to request an external root. `ExternalVas` fixes the parent to boot `CLIENT/DEVICE`. | New VAS is allocated under the VMM's fresh device with `NV_VASPACE_ALLOCATION_INDEX_GPU_NEW` (zero index) before root copying. |
| Root handoff | `ExternalVas::attach` sends device `SET_PAGE_DIRECTORY` (`0x00801813`) for SexOS's private root, coherent or local. | `r535_mmu_promote_vmm` sends `NV90F1_CTRL_CMD_VASPACE_COPY_SERVER_RESERVED_PDES` (`0x90f10106`) on the new VAS. Its 2 or 3 level descriptors use local VRAM aperture `1`. |
| Golden C56F | `GoldenContext::allocate_channel` calls `Session::alloc_gr_channel_observed`, whose RM parent is fixed boot `CLIENT/DEVICE`. | `r535_gr_oneinit` allocates its privileged C56F under the **fresh VMM device** and sets `hVASpace` to that VMM's VAS. |
| Promotion/C797 | `GoldenContext::promote` rejects clients/subdevices other than fixed boot handles; `initialize_golden_gr_object` also fixes the client. | Promotion controls the fresh VMM's subdevice, with `hChanClient` equal to its client and `hObject` equal to its C56F channel, then allocates/frees C797. |

The local-root SexOS feature changes the table aperture but retains the
external-root VAS protocol and fixed RM object tree. The v161 run with
privileged local-video context PTEs still returned `NV_ERR_INVALID_ARGUMENT`
(31), so that result cannot
by itself distinguish VAS protocol, parent tree, context contents, or another
argument. The v8 Void capture is designed to supply the missing golden
promotion and reserved-PDE bytes, but its current filter omits the preceding
startup `GSP_RM_ALLOC` objects; a later narrow allocation capture may still
be required to prove the whole parent chain.

## Source-backed pieces already available

- `Session::open_device` has the exact 108/56/4-byte ROOT/DEVICE/SUBDEVICE
  parameter templates. It currently fixes their handles and uses `alloc`,
  which checks RM status but not the full returned allocation identity.
- `Session::alloc_va_space(client, device, object)` has the 48-byte zeroed
  `FERMI_VASPACE_A` GPU_NEW request used by Nouveau. It neither owns the new
  client/device nor copies reserved PDEs.
- `gr_vm::stage_local_image` can build and read-back verify a private local
  table hierarchy. `GoldenContext` retains its context extents and channel
  backing after uncertain RPC results. Its hierarchy is intended for
  `SET_PAGE_DIRECTORY`; it has not been shown to satisfy the distinct
  `COPY_SERVER_RESERVED_PDES` level descriptors/reserved VA contract.

## Required implementation boundary

1. Add a per-VMM `RmTree` owner with selected, non-conflicting client/device/
   subdevice/VAS/channel handles. Allocate ROOT, DEVICE, SUBDEVICE, VAS in
   source order. Every step must check full outer/inner identity and status;
   record `Attempted` **before** an RPC and retain all successful or ambiguous
   objects through the one-shot diagnostic park. A transport timeout must not
   trigger a second allocation or `FREE(root)` while the GPU may still DMA.
2. Build an owned local hierarchy and encode a bounded
   `COPY_SERVER_RESERVED_PDES` control from the R535 `ctrl90f1.h` layout.
   Validate its 2/3 physical level descriptors against the actual staged
   hierarchy, its reserved virtual interval, and the returned control bytes.
   The current private root cannot simply be relabeled as Nouveau's levels.
3. Parameterize `ExternalVas` or add a separate owned `ReservedPdeVas` state
   machine. Do not send `SET_PAGE_DIRECTORY` in the same source-matched lane.
   Require a receipt before exposing its handle to golden C56F.
4. Parameterize golden C56F allocation, promotion, and C797 allocation/free
   with the *same* `RmTree` identity. Check C56F `hVASpace` and promotion
   `hChanClient`/target subdevice/channel against it; preserve all VRAM and
   table leases on every ambiguous reply. No GPFIFO publication is needed.
5. Keep the existing feature and boot tree untouched. A separate opt-in
   feature should stop after each correlated boundary, with one fresh GPU
   epoch per hardware test. Retirement of a possibly live golden channel
   requires an independent idle/reset proof before any cascade free.

The source-backed request templates make this feasible, but the present APIs
cannot yet express the Nouveau VAS attach and fresh-parent constraints. An
opt-in feature that merely allocates a fresh ROOT while continuing to use the
old `ExternalVas` and fixed-parent golden methods would produce a misleading
comparison. The next implementation should start with the `RmTree` and
`ReservedPdeVas` host codecs/state tests, then wire golden after v8's raw
root/promotion comparison identifies the exact level count and address
conventions on this GA104.

Sources: [Nouveau VMM promotion](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/r535.c#L29-L88), [Nouveau golden GR path](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/gr/r535.c#L121-L195), [golden C56F parameters](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/gr/r535.c#L255-L364), [Nouveau R535 client/device allocation](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/r535.c#L491-L558), and [SexOS v161 result](X17_GA104_V161_GR_PRIV_PTE_2026_12_03.md).
