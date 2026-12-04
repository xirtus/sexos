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
| R3 | GFX ring: CP RS64 program-counter setup, ring buffer, rptr/wptr writeback, PM4 NOP/WRITE_DATA/RELEASE_MEM fence | simulated CP consumes PM4 | |
| R4 | SDMA 6.1.1 ring: queue setup, COPY_LINEAR, FENCE, TRAP | simulated SDMA engine copies memory | |
| R5 | Compute: MEC queue (HQD or MES), DISPATCH_DIRECT, user queue | simulated dispatch records registers | |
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

Still unknown until the A14 boots (cannot be learned from code): the IP
discovery segment bases on this exact part, and real PSP/PMFW answer times.
