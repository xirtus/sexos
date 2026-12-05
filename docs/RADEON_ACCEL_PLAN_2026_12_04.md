# Radeon acceleration plan (Strix Halo, Radeon 8060S), 2026-12-04

Goal: GPU compute and graphics on the ASUS TUF A14's Radeon 8060S (GC 11.5.1,
RDNA 3.5, 40 CUs), driven natively by SexOS, with a Radeon back end for Satin
(Vulkan compute) and Bobbin (SPIR-V compiler) so Zebra and llama.cpp-style
workloads run on it. Built before the laptop arrives: every stage is proven on
the host against simulated registers first, then on the A14.

Rules: clean-room. Register and structure facts come from AMD's MIT-licensed
headers; the Linux driver is read for the order of operations only. Code is
`GPL-2.0-or-later OR MIT`. The display engine stays in `crates/sex-gpu-amd`
(display thread); this work lives in `crates/sex-gpu-amd-accel` so the two
never edit the same files. Host gate: `scripts/amd_accel_host_gate.sh`.

| Stage | What | Proof without hardware | Status |
|---|---|---|---|
| R1 | PSP 14.0.1 kernel-mode ring, TOC/TMR, LOAD_IP_FW; SMU 14.0.x mailbox and messages; firmware headers (TOC, v2 bin lists) | simulated sOS executes frames, fences, TMR placement, ring wrap; simulated PMFW with busy/refusal/timeouts | PR #1059 |
| R2 | GFX 11 firmware headers (F32 PFP/ME/MEC + jump table, RLC v2.3, IMU, MES, SDMA v2 two-thread), the Strix Halo load list and order, IMU power-up via SMU, RLC bootload wait | header values of the real linux-firmware files (2026-12-04) rebuilt as fixtures; full power-up through simulated PSP, PMFW and RLC | PR #1059 |
| R3 | GFX ring (legacy CP_RB0 path, F32): ring buffer with rptr/wptr writeback and 256-dword padding, CP_RB0 resume, clear state (GFX 11 context defaults), PM4 builders (WRITE_DATA, SET_*_REG, RELEASE_MEM fence, INDIRECT_BUFFER, ACQUIRE_MEM, DISPATCH_DIRECT), ring test, IB + fence, doorbell or register write pointer | simulated CP consumes PM4 from the ring and IBs, loads clear state, writes fences; ring wrap, RingFull, hung CP | this PR |
| R4 | SDMA 6.1.1 ring: queue resume, enable/halt, COPY_LINEAR and CONST_FILL (split at 1 GiB), 64-bit FENCE, TRAP, INDIRECT on an 8-dword boundary, ring test | simulated SDMA engine copies and fills memory, writes back a 64-bit byte read pointer | this PR |
| R5 | MES 11 (scheduler + KIQ pipes) bring-up, SET_HW_RESOURCES(_1), QUERY_SCHEDULER_STATUS; kernel compute queues mapped by MES (ADD_QUEUE map_legacy_kq) after KIQ SET_RESOURCES; compute MQD; dispatch packets | simulated MES runs API frames, KIQ maps the scheduler, an "add one" fake shader runs through a compute IB; old firmware and silent MES refused | this PR |
| R6 | Satin Radeon back end + Bobbin RDNA 3.5 (gfx1151) code generation | LLVM `--mcpu=gfx1151` disassembler as oracle, like nvdisasm for Ampere | |
| H1 | First run on the A14: PSP census, SMU version, GFX ring fence | A14 | waits for the laptop |

Strix Halo's GC 11.5.1 command processors are F32 (v1 firmware headers), not the RS64 cores of the GC 11.0 dGPUs; the IMU image may come from the platform firmware (PSP is then sent address 0).

What has to be learned on the hardware (H1): the IP discovery segment bases
for MP0/MP1/GC, whether Strix Halo's sOS leaves the response status clean
(`Psp::strict`), and how long PSP and PMFW take to answer.

## Where every value comes from (Andreas, 2026-12-04: proven data first, guess last)

Register offsets, command ids, structure layouts and firmware types come from
AMD's MIT headers. Behaviour, order and timing come from reading the Linux
amdgpu driver (master, 2026-12-04); our Rust is written from that study, not
copied. Firmware layouts were checked against the real linux-firmware files.

| Behaviour | Linux source | Ours |
|---|---|---|
| Strix Halo PSP (MP0 14.0.1) uses the 13.0 APU code path, sOS started by the platform, no bootloader, TOC + TA, no RLC autoload | `amdgpu_psp.c` `psp_early_init`, `psp_v13_0.c` | `psp.rs` |
| Ring create: wait C2PMSG_64 & 0x8000FFFF == 0x80000000, write 69/70/71, write 2<<16, 20 ms, wait again | `psp_v13_0_ring_create`, `psp_wait_for` | `Psp::ring_create` |
| Mailbox waits 100 000 x 1 us; fences 20 000 polls 150-300 us apart | `AMDGPU_MAX_USEC_TIMEOUT`, `psp_timeout = 20000`, `psp_cmd_submit_buf` | `Budget::default` |
| Non-zero command status only warns (some sOS builds leave it dirty) | `psp_cmd_submit_buf` | `Psp::strict = false` |
| TMR: size from LOAD_TOC, 1 MiB aligned | `psp_tmr_init`, `PSP_TMR_ALIGNMENT` | `tmr_aligned` |
| Frame/write pointer: wptr in dwords, frame = 16 dwords, wraps at ring size | `psp_ring_cmd_submit` | `Psp::submit` |
| PMFW: pre-poll (skipped for the first message), clear resp, write arg, write msg, poll; 2 s at 1 us; BUSY not retried; an unknown answer marks PMFW hung | `smu_msg_v1_send_msg`, `default_timeout = usec_timeout * 20` | `Smu::send` |
| GFX clock range: SetSoftMinGfxclk then SetSoftMaxGfxClk (hard min would override soft max); VCN/JPEG power with argument `inst << 16` | `smu_v14_0_0_set_soft_freq_limited_range`, `smu_v14_0_set_vcn_enable`, `smu_v14_0_set_jpeg_enable` | `Smu::gfx_clock_range`, `vcn_power`, `jpeg_power` |
| APU: PMFW EnableGfxImu(1) after PSP has loaded firmware | `smu_set_gfx_imu_enable`, `smu_v14_0_set_gfx_power_up_by_imu` | `Smu::power_up_gfx_by_imu` |
| Firmware load order = `AMDGPU_UCODE_ID` order; F32 MEC split into image + jump table; IMU from IFWI when the file is missing (address 0, 66304 bytes) | `psp_load_non_psp_fw`, `amdgpu_ucode_init_single_fw`, `imu_v11_0_init_microcode` | `firmware::gfx11_apu` |
| RLC bootload done: CP_STAT == 0 and RLC_RLCS_BOOTLOAD_STATUS (GC seg 1, 0x4e7e) bit 31, polled 100 000 x 1 us | `gfx_v11_0_wait_for_rlc_autoload_complete` | `gfx::wait_autoload` |
| R3: legacy gfx ring (`amdgpu_async_gfx_ring = 0` default), CP_RB0 resume: WPTR_DELAY, VMID, RB_BUFSZ = log2(bytes/8), BLKSZ = BUFSZ-2, KMD queue, rptr/wptr-poll addresses, 1 ms, base, RB_ACTIVE, doorbell control + range | `gfx_v11_0_cp_gfx_resume`, `gfx_v11_0_cp_gfx_set_doorbell` | `GfxRing::resume` |
| R3: start: MAX_CONTEXT = 8-1, DEVICE_ID 1, ME/PFP run, PREAMBLE begin, CONTEXT_CONTROL 0x80000000 x2, clear state extents, PA_SC_TILE_STEERING_OVERRIDE, PREAMBLE end, CLEAR_STATE | `gfx_v11_0_cp_gfx_start`, `gfx_v11_0_get_csb_size`; values from `clearstate_gfx11.h` (generated by `scripts/gen_gfx11_clear_state.py`, 7 extents, 934 values) | `GfxRing::start`, `clear_state.rs` |
| R3: ring padding: Pm4 rings to 256 dwords with one NOP header covering the rest; MES rings 1, SDMA 16 with NOP 0 | `gfx_v11_ring_insert_nop`, `align_mask` 0xff / 1 / 0xf, `amdgpu_ring_pad_to_align` | `ring::Kind`, `Ring::finish` |
| R3: ring test SCRATCH_REG0 0xCAFEDEAD -> 0xDEADBEEF via SET_UCONFIG_REG, 100 000 x 1 us | `gfx_v11_0_ring_test_ring` | `GfxRing::test`, `ComputeQueue::test` |
| R3: fence RELEASE_MEM with GCR writeback, CACHE_FLUSH_AND_INV_TS_EVENT, DATA_SEL 2 (64-bit) | `gfx_v11_0_ring_emit_fence` | `Pm4::fence` |
| R3: IB packet, compute adds VALID; ACQUIRE_MEM GCR sync before compute IBs | `gfx_v11_0_ring_emit_ib_gfx/_compute`, `gfx_v11_0_emit_mem_sync` | `Pm4::indirect_buffer`, `Pm4::mem_sync` |
| R3: doorbell layout (KIQ 0, MEC 3, MES 0xb/0xc, GFX 0x8b, SDMA 0x100, index << 1) | `amdgpu_doorbell.h` NAVI10 layout used by soc21 | `gfx::doorbell` |
| R4: SDMA resume order, RB_SIZE, PRIV, rptr writeback + F32 wptr poll, MINOR_PTR_UPDATE, doorbell, watchdog max(usec_timeout/100000,1), UTCL1 RESP_MODE 3 / REDO_DELAY 9, L2 policies, unhalt, ring + IB enable | `sdma_v6_0_gfx_resume_instance`, `sdma_v6_0_enable`, `sdma_v6_0_ctxempty_int_enable` | `SdmaRing::resume`, `sdma::enable` |
| R4: SDMA write pointer and read pointer count bytes (wptr << 2, rptr >> 2) | `sdma_v6_0_ring_set_wptr`, `sdma_v6_0_ring_get_rptr` | `SdmaRing::commit`, `Ring::rptr` |
| R4: packets COPY_LINEAR / CONST_FILL (count = bytes-1, 1 GiB max), FENCE MTYPE 3 (+ high half at addr+4), TRAP, WRITE_LINEAR ring test, INDIRECT with NOP pad (2 - wptr) & 7 | `sdma_v6_0_emit_copy_buffer`, `_emit_fill_buffer`, `_ring_emit_fence`, `_ring_test_ring`, `_ring_emit_ib` | `sdma::emit`, `SdmaRing::run_ib` |
| R5: MES enabled with its own KIQ pipe on GC 11.5.x | `amdgpu_discovery_set_mes_ip_blocks` | `Mes::bring_up` |
| R5: MES start (reset, PC per pipe, active), firmware version in CP_MES_GP3_LO, kiq_setting (RLC_CP_SCHEDULERS 0x80 \| me 3 \| pipe 1), KIQ HQD registers, KIQ MAP_QUEUES of the scheduler (ME 2, engine 5), ring test | `mes_v11_0_enable`, `mes_v11_0_get_fw_version`, `mes_v11_0_kiq_setting`, `mes_v11_0_queue_init_register`, `gfx11_kiq_map_queues`, `mes_v11_0_kiq_hw_init` | `Mes::enable`, `Mes::bring_up` |
| R5: MES MQD (incl. the RPTR_BLOCK_SIZE double shift that leaves it 0) and compute MQD values; defaults from `gc_11_0_0_default.h` | `mes_v11_0_mqd_init`, `gfx_v11_0_compute_mqd_init` | `mes::mes_mqd`, `mes::compute_mqd` |
| R5: API frame layout (64 dwords; field offsets from `mes_v11_api_def.h`, compiled to check); SET_HW_RESOURCES values (VMID masks 0xff00, GDS 0x1000, compute HQD 0xc x 4 pipes, gfx 0x2, SDMA 0xfc, aggregated doorbells 0x800+2i, flags 0x447); SET_HW_RESOURCES_1 from fw 0x52; legacy queue map needs fw >= 0x47 | `mes_v11_0_set_hw_resources(_1)`, `mes_v11_0_hw_init`, `amdgpu_mes_init` | `MesResources::linux_gc11_5`, `Mes::bring_up` |
| R5: every API call: clear status, frame + QUERY_SCHEDULER_STATUS writing the ring fence, wait 2.1 s, status must be set | `mes_v11_0_submit_pkt_and_poll_completion` | `Mes::submit_api` |
| R5: KCQ: KIQ SET_RESOURCES (all queues, unmap latency 0xa), ring i -> pipe i % 4, queue i / 4, doorbell (3 + i) << 1, ADD_QUEUE with map_legacy_kq | `amdgpu_gfx_mes_enable_kcq`, `gfx11_kiq_set_resources`, `amdgpu_gfx_compute_queue_acquire`, `mes_v11_0_map_legacy_queue` | `compute::first_queue`, `ComputeQueue::map` |
| R5: dispatch: COMPUTE_START/NUM_THREAD/PGM_LO (addr >> 8)/RSRC1-3/USER_DATA, DISPATCH_DIRECT, CS_PARTIAL_FLUSH | `gfx_v9_0_do_edc_gpr_workarounds` pattern (GFX 11 has no in-kernel dispatch) | `compute::emit_dispatch` |
| Ours (no Linux counterpart): COMPUTE_RESOURCE_LIMITS = 0 and TMPRING_SIZE = 0 (no scratch); `begin` refuses to overwrite unread ring words (Linux trusts its fences); NBIO doorbell aperture / SDMA doorbell range left to the caller (NBIO version known only at H1) | none | `compute::emit_dispatch`, `Ring::begin` |

Still unknown until the A14 boots (cannot be learned from code): the IP
discovery segment bases on this exact part, and real PSP/PMFW answer times.
