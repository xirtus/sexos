# x17 GA104 v104: R535 VRAM memory-list registration

The signed v104 image (`c9a379c4b63aa0f33002325832e9a729e4978b6c3bf9f0bc2d65e1963349124e`) was written to slot A. The desktop accepted it: `[files.update.healthy] slot=A trial=None version=104`. A one-time `SexOS with NVIDIA GPU` boot then ran the standalone `diagnostic-vram-memlist` feature on the Dell x17 GA104M (`10de:24dd`) in PD 53.

The x17 reported GSP-RM ready with R535.113.01 firmware and a clean VT-d baseline. The one-shot probe reserved 32 KiB at physical VRAM offset `0x2080000` from the first eligible host-owned region and sent R535 function 4, class `NV01_MEMORY_LIST_FBMEM` (`0x82`), for eight pages under handle `0x8200c001`:

```text
[nvidia.gsp.ready] chipset=0x174 vram_mib=8192 wpr2_lo=0x1ffe000 wpr2_hi=0x1ffee00 events=5 ms=2019
[nvidia.rm.ready] other_events=0
[nvidia.vram.memlist] attempt class=0x82 handle=0x8200c001 addr=0x2080000 bytes=32768 pages=8
[nvidia.vram.memlist] registered handle=0x8200c001 reply=Acknowledged physical_custody=host_epoch
[nvidia.vram.memlist] freed client=0xc1d00001 handle=0x8200c001 receipt=object never_mapped=1 never_submitted=1
[nvidia.vram.memlist] complete registration=correlated free=Object { client: 3251634177, object: 2181087233 } range=retained_by_owner
```

The boot log's VT-d samples from prelude through GSP initialization all reported `drained=0 zero=0 other=0`, and the RM checks reported `other_events=0`. The host reservation stayed pinned for the GPU epoch even after the GSP handle was freed.

This run proves that GSP-RM acknowledged registration and correlated FREE for this host-reserved extent. The diagnostic did not map the pages into a GPU VAS, write VRAM, create a channel, or submit a copy. A successful VRAM round trip remains the next hardware gate. The follow-up instrumentation in commit `69066e313` was committed after the v104 image was signed and was not part of this run.

Source: `hw nvidia`, `hw nvidia.vram.memlist`, `hw vtd`, and `hw files.update` over Tether on the v104 one-time NVIDIA boot. The [filtered NVIDIA log](data/x17_v104_memlist/nvidia.txt), [VT-d log](data/x17_v104_memlist/vtd.txt), and [update receipt](data/x17_v104_memlist/files.update.txt) are preserved with a [SHA-256 manifest](data/x17_v104_memlist/SHA256SUMS). The complete live readbacks also remain locally at `/tmp/sexos-handoff-20261130/x17-v104-memlist-live/`.
