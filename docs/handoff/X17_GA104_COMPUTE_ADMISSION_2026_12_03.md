# GA104 compute admission from the R535 copy baseline

The x17 has verified CE2 VRAM copies, but it has **not executed a compute grid in SexOS**. This lane adds a host-side packet draft and exact range checks in `compute_probe.rs`; it does not publish a GPFIFO entry or grant a GR channel. The GPU server now logs `c7c0` in its R535 device class receipt so the next signed hardware run can confirm class-list support directly.

## Evidence already in hand

| Observation | What it establishes | Limit |
| --- | --- | --- |
| Void v6 R535 bounded RPCs allocated `0xc7c0` three times in control and copy phases | GSP-RM can create an Ampere compute class object in that Linux run | No compute dispatch or output was recorded |
| Void v7r3 queue family 0 had flags `0xf`; two 4096-byte NVK copies matched full readback | The pinned NVK queue advertises compute and the transfer path works | The v7r3 command stream is copy-only |
| SexOS v146/v147/v149/v150 completed guarded CE2 round trips and bounded fences | A working R535 GSP transport, VAS, GPFIFO, CE and teardown basis | CE2 runlist/channel numbers do not imply GR route or compute ownership |
| `sex-satin` has C7C0 method and QMD v03_00 encoders checked against committed NVIDIA class headers | Host code can form a candidate command and release fence | Encoding alone is not hardware execution |

The x17 v7r3 raw GPFIFO entries encode byte length in high-dword bits 30:8, equivalent to the Satin dword count in bits 30:10. The 36-byte and 116-byte oracle entries at `0x3ffffa0000` are host checked in `tests/compute_probe.rs`. The v7 decoder still lacks a direct producer-to-EXEC join; the numbers are not a compute trace.

## Code boundary

`compute_probe::draft` requires the live R535 class list to contain `0xc56f` and `0xc7c0`, validates disjoint and representable program/root/QMD/scratch/push/fence GPU VAs, bounds the grid, scratch commitment and QMD root size, and returns QMD bytes, a compute setup/dispatch push packet, a GPFIFO entry encoding and a nonzero fence token. It never allocates an RM object, schedules a GR channel, writes USERD, rings a doorbell, or retires memory. The eventual owner must verify its mapping capabilities and keep every backing page pinned until the fence completes or physical reset is proved.

## Next executable proof

1. Capture a separate Void R535 **compute dispatch and no-dispatch control** on the same pinned Nouveau 6.13.8 / NVK 25.0.3 stack. Record a deterministic 4 KiB output and fence, bounded RPCs, NVK push dump, armed GPFIFO readback, class/channel/engine binding, and the direct EXEC descriptor VA/length join. Zero dropped records is required before treating the trace as a byte-level oracle.
2. In SexOS, query the now-logged `c7c0` class, discover a GR runlist/engine route, allocate a fresh GR channel and C7C0 object, and verify its USERD/token/schedule state separately from CE2. Bind mapped program, root, QMD, scratch, output and fence windows with one GPU epoch owner.
3. First submit a no-dispatch packet, then one 1-block program that writes a known output. Require the expected output bytes, fresh fence payload, GP_GET advancement and no GSP/MMU/VT-d faults. Keep all mappings pinned on timeout; stop/free the GR channel and verify reset before reclaiming any page.

No powered HDMI monitor is needed for this headless path. A working Vulkan or CUDA claim requires further execution, resource, fault and teardown coverage.
