# Intel GPU acceleration (Tiger Lake iGPU, x17) — plan and provenance

Goal: the x17's Intel iGPU (Gen12 / Xe-LP, device 9a60) does Display's pixel
work, then compositing, then general GPU work, with our own Rust driver code.
Linux i915 is read to learn how the hardware behaves; no code is shared.

## Stages

| Stage | What | State |
|---|---|---|
| G1 | Copy engine BCS0: execlists, context, GPU page table, fences; Display boot self-test (fill + copy, timed vs CPU) | this PR, flag `intel::GPU_ACCEL` off until the x17 receipt |
| G2 | Display after takeover: front-to-back row copies, fills and scrolls on BCS0 instead of the CPU; job pipelining (several in flight) | next |
| G3 | Render engine (RCS0) with a 3D/compute pipeline for blending, scaling, rounded corners and shadows (needs the RCS context image + EU kernels) | later |
| G4 | Vulkan for the iGPU (Mesa ANV port on the same OS boundary as NVK), video decode on VCS | later |

TAKEOVER (Display owning the planes) has never run on hardware; the first x17
batch turns it on together with the self-test.

## Memory and authority

* Everything lives in Display's scanout region (slot 28, region 0x4211): two
  frames, the cursor, then the engine area (`IntelScanout::engine`). BOOT maps
  the whole region into the GGTT at 0x1000_0000 and the IOMMU maps it for the
  iGPU (domain of Display only), so the engine can reach nothing else.
* The engine area: status page, 4-page context image, 16 KiB ring, scratch,
  then a 4-level page table (PML4, PDP, PD, one table per 2 MiB) that maps the
  region at the same GPU addresses as the GGTT.
* The register lease grows from 0xd0000 to 0x140000 bytes: the GT forcewake
  acknowledge (0x130044) and the PCODE mailbox (0x138124) sit above the old
  end. Still below the GGTT half (BAR0 + 8 MiB), which only BOOT writes.

## Provenance (i915 behaviour each piece follows)

| Behaviour | i915 source |
|---|---|
| GT forcewake request 0xa188 / ack 0x130044, masked FORCEWAKE_KERNEL | intel_uncore.c `fw_domain_get`, gen12 fw ranges (0x22000-0x23fff = GT) |
| PAT 0 WB, 1 WC, 2 WT, 3 UC, 4-7 WB | intel_gtt.c `tgl_setup_private_ppat` |
| PTE = addr, present, RW, PAT bits 3/4/7; PDE cached | gen8_ppgtt.c `gen12_pte_encode`, `gen8_pde_encode` |
| Context image: gen12_xcs_offsets LRI layout, CONTEXT_CONTROL inhibit-syn + restore inhibit, ring regs, PDP0 = PML4, MI_MODE stop-ring cleared at 0x60 | intel_lrc.c `set_offsets`, `__lrc_init_regs`, `init_common_regs`, `lrc_ring_mi_mode`, `lrc_update_regs` |
| Descriptor: GGTT LRCA, legacy 64-bit, valid, privileged; ccid sw id <<37, class <<61 | intel_lrc.c `lrc_descriptor`, intel_execlists_submission.c `__execlists_schedule_in` |
| Engine on: HWSTAM ~0, RING_MODE disable legacy, MI_MODE run, HWS_PGA | intel_execlists_submission.c `enable_execlists` |
| CSB reset: ptr 11/11, entries -1 | intel_execlists_submission.c `reset_csb_pointers` |
| Submit: ELSQ 0x510 ports, EL_CTRL_LOAD 0x550; force restore only first | `write_desc`, `execlists_submit_ports`, `execlists_update_context` |
| Job start: preparser off, MI_FLUSH_DW invalidate TLB to PPHWSP scratch | gen8_engine_cs.c `gen12_emit_flush_xcs` |
| Job end: MI_FLUSH_DW, fence via MI_FLUSH_DW store GGTT, user interrupt, arbitration on, 2-dword wa tail | gen8_engine_cs.c `gen12_emit_fini_breadcrumb_xcs`, `gen8_emit_wa_tail` |
| XY_FAST_COPY_BLT and XY_COLOR_BLT encodings | intel_migrate.c `emit_copy`, `emit_clear` |
| Linear scanout: 4 KiB base alignment, 64-byte stride, no VT-d guard on display 12 | skl_universal_plane.c `tgl_plane_min_alignment`; intel_display.c `intel_scanout_needs_vtd_wa` |

## x17 receipt to check

`[display.intel.gpu] step=selftest ok=1 ... fill_cycles gpu_copy_cycles cpu_copy_cycles`.
On failure: `step=<where> ok=0 head tail acthd execlist eir esr fault csb_write seqno`
plus `[display.intel.gpu.csb]` entries.
