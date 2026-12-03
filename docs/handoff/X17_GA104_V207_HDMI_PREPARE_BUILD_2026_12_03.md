# x17 v207 HDMI preparation build

Source branch `codex/ga104-compute-graphics-integration`, commit `0a253d07a`.
This opt-in build uses `diagnostic-hdmi-prepare` to qualify a fresh GA104/R535
GPU epoch, retain one host VRAM allocator, register private instance memory,
stage a 1080p60 or 720p60 color-bar surface, and reserve two coherent display
pushbuffer pages. It stops before SOR assignment or display submission.

`cargo check --locked -q -p sexgpu-nv --target x86_64-unknown-none
--features diagnostic-hdmi-prepare` passed. The existing HDMI preparation
simulator test passed. The release GPU ELF was built with
`RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie'` and is x86-64 ET_DYN,
SHA-256 `af800e3539646ff64951b89b88e45e7ee91439ad2873e358c817e87fa4187577`.

The accepted signed v206 parent image verified as version 206 and has SHA-256
`dde576d97fb5e03c0edc3c6831361a71cf82143bc2562bec33bb7d6c18b35516`.
`scripts/x17_boot_overlay.py` replaced only `servers/sexgpu-nv` and verified
26 unchanged files. The v207 image SHA-256 is
`3c7001c5d9b054133830450b0ee2b58034ede216a20e1e9cb54155da8641ee6c`.
The signed release verifier returned `good: version 207 (34603008 bytes)`.
The local bundle and overlay receipt are at
`/tmp/sexos-handoff-20261130/x17-v207-hdmi-prepare/`.

Tether accepted the update into trial slot A while v206 remained accepted.
The first restart selected the normal profile, which accepted v207 and put
the RTX in D3cold. `boot once nvidia` then selected the NVIDIA entry without
changing the normal default.

On the powered HDMI input, the NVIDIA boot logged GSP ready on GA104
(`vram_mib=8192`, `ms=2056`) and the expected GA104 flush-page register
through RISC-V, Booter and init-done. `hw nvidia.hdmi.prepare` reported:

```text
pramin_local_base=0x0 firmware_pool_candidate=0x2080000+0x8000
admitted epoch=1 head_sleep=0xf framebuffer_disjoint=1 host_vram_inherited=0
route path=3 connector=2 display=0x1000 head=0 window=0 mode=Some(P1080p60)
edid_fnv64=57a3a31d0dcbc8cf
prepared mode=P1080p60 instance=0x2080000 core_dma=0x52567000
window_dma=0x52568000 channels=Reserved
complete stage=prepared sor=unassigned update=not_submitted vram=retained dma=retained
```

All ten sampled `[nvidia.iommu]` phases from `before_command` through
`rm_display` reported domain 7, zero drained faults, zero page-zero reads,
zero other faults, and zero unit overflows. The postflight quiet-window guard
returned successfully; no RM fault was reported. RM's prior route inventory
showed no active output on heads 0–3 and panel-reserved SOR mask `0x2`.
The user observed no HDMI image, as expected: this build never assigned a
SOR or submitted display PUT. The result proves the new live preparation
path but does not prove an active scanout, visible output, or teardown.
