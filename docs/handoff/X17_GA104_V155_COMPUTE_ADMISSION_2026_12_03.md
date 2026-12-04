# x17 GA104 v155 compute admission: hardware receipt

Signed v155 (`c94ab925ec07924641501762f8d83e348a0a5d8619b100533418a52b2fb93134`) replaced only the GPU server over accepted v154. `sexos-release verify` accepted the image, and QEMU UEFI reached three display heartbeats with no panic. The x17 accepted v155 in its normal profile, ran the one-time NVIDIA entry, and returned to the normal profile.

R535 initialized on the RTX 3070, advertised C56F and C7C0, and returned nine GR context buffers totaling 11,780,608 bytes. The bounded diagnostic reserved GR0 channel ID 32, staged eight coherent mappings in a private VAS, attached that VAS at root `0x52573000`, and parked. The reported method buffer was 20,480 bytes. **No GR channel was allocated, no context was promoted, and no GPFIFO entry was submitted.** The retained BOOT DMA lease was not released on park.

The GA104 flush register held `0x00525660` through GSP initialization. Every logged VT-d guard phase showed zero drained faults, zero page-zero reads, and zero overflows. This proves GR address-space staging on the x17, not compute execution or graphics output.

Selected lines: [x17_v155_compute_admission.txt](data/x17_v155_compute_admission.txt). Full Mac Tether session: `sexwork/tether/logs/session-20261203-013441.log`, SHA-256 `2a27514e1fdb0c53794b973acbff326b7171a866cce439e18041978661c02e78`.

Next: complete source-backed golden channel promotion and retained child-context ownership before enabling a GR channel allocation. A later bounded no-op/fence submission requires a new GPU epoch and its own fault guard.
