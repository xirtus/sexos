# x17 GA104 v109: two verified CE2 VRAM round trips

Signed v109 (`24c92ef9e9ff8209e9113ae3ff81dd49cbf89a2aec442608604053aac9505759`) was accepted in slot B and booted through the one-time NVIDIA entry. Relative to the working v107 boot image, its only module change was `servers/sexgpu-nv` (`7dce0db98f4db6b060e0c14b573203bb8dac9b2afe209e6df87fa6168ecdb7d5`). It ran the two-pass diagnostic from `ded4f0f87`. PD 53 stayed in epoch 1; no crash or service restart was logged. The framebuffer flush register matched the current DMA page through `init_done`. Sampled RTX VT-d counters remained zero, including overflow count.

The [copy trace](data/x17_v108_109_copy/v109_copy.txt) shows one class `0x82` registration for 32 KiB at `0x2080000`, then two independent 64-byte sysmem → VRAM → sysmem copies on CE2/runlist 1:

| Pass | CHID | Seed | VRAM bounce | Completion |
| --- | ---: | ---: | ---: | --- |
| 0 | 0 | `0xb7` | `0x2080000` | `GP_GET=GP_PUT=1`, copy fence `1`, terminal fence `2`, guards verified; stop/free and idle checks passed |
| 1 | 8 | `0x48` | `0x2081000` | `GP_GET=GP_PUT=1`, copy fence `1`, terminal fence `2`, guards verified; stop/free and idle checks passed |

Each pass used a separate VAS, USERD, DMA backing and destination. The second began after the first channel stopped and the VT-d quiet gate passed. VRAM registration, VAS mappings and DMA backing remained pinned after the diagnostic; this is a two-copy execution proof, not yet a resource retirement or hot-swap proof. HDMI scanout is also unverified.

## v108 failure and build guard

The preceding signed v108 boot (`e3e5cea249cd372a1e28d0d6b153eaae4025a02b159c6c8d7e680507c066d1cb`) reached the desktop in slot A, but its NVIDIA entry faulted PD 53 before the driver logged a start. Its GPU ELF was accidentally built without the release `RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie'`: it was `ET_EXEC` with no relocations. The fault at RIP `0x74020b82` maps to the allocator spinlock's `cmpxchg` targeting unrelocated `0x362000`. Eight service restarts hit the same page fault. This is a host build error, not evidence of a GPU or VT-d fault. v109 used an `ET_DYN` ELF with `R_X86_64_RELATIVE` relocations. The x17 overlay builder now rejects non-`ET_DYN` GPU ELFs before image composition.

The [v108 PD 53 fault log](data/x17_v108_109_copy/v108_pd53.txt), [v109 NVIDIA log](data/x17_v108_109_copy/v109_nvidia.txt), [VT-d samples](data/x17_v108_109_copy/v109_vtd.txt), [flush readbacks](data/x17_v108_109_copy/v109_flush.txt), [crash check](data/x17_v108_109_copy/v109_crash.txt) and [update receipt](data/x17_v108_109_copy/v109_update.txt) are archived with [SHA-256 hashes](data/x17_v108_109_copy/SHA256SUMS).
