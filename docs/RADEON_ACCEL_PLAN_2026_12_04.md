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
| R1 | PSP 14.0.1 kernel-mode ring, TOC/TMR, LOAD_IP_FW; SMU 14.0.x mailbox and messages; firmware headers (TOC, v2 bin lists) | simulated sOS executes frames, fences, TMR placement, ring wrap; simulated PMFW with busy/refusal/timeouts | this PR |
| R2 | GFX 11 firmware headers (RS64 PFP/ME/MEC + stacks, RLC, IMU, MES, SDMA v3), the Strix Halo load list and order, IMU power-up via SMU | real linux-firmware files parsed in CI (header fields only) | next |
| R3 | GFX ring: CP RS64 program-counter setup, ring buffer, rptr/wptr writeback, PM4 NOP/WRITE_DATA/RELEASE_MEM fence | simulated CP consumes PM4 | |
| R4 | SDMA 6.1.1 ring: queue setup, COPY_LINEAR, FENCE, TRAP | simulated SDMA engine copies memory | |
| R5 | Compute: MEC queue (HQD or MES), DISPATCH_DIRECT, user queue | simulated dispatch records registers | |
| R6 | Satin Radeon back end + Bobbin RDNA 3.5 (gfx1151) code generation | LLVM `--mcpu=gfx1151` disassembler as oracle, like nvdisasm for Ampere | |
| H1 | First run on the A14: PSP census, SMU version, GFX ring fence | A14 | waits for the laptop |

What has to be learned on the hardware (H1): the IP discovery segment bases
for MP0/MP1/GC, whether Strix Halo's sOS leaves the response status clean
(`Psp::strict`), and how long PSP and PMFW take to answer.
