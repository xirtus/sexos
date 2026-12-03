# x17 GA104 golden GR VAS FREE: signed v204

Nouveau v6.13 R535 frees the temporary golden channel and then unrefs its
VMM while retaining the global GR context buffers:
[`r535_gr_oneinit` lines 1916–1928](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/gr/r535.c#L1916-L1928).
SexOS v203 physically proved an identified golden-channel `FREE` with zero
CHRAM and clean GSP/VT-d postflight. See the [v203 result](X17_GA104_GOLDEN_CHANNEL_FREE_V203_2026_12_03.md).

The default-off `diagnostic-graphics-gr-fresh-golden-vas-free` feature
requires that channel retirement and the exact attached golden VAS identity,
then calls `RM_FREE` for VAS `0x90f10000` under golden client `0xc1d00002`.
It requires a correlated handle reply, a 250 ms quiet window, zero golden
CHRAM, no GSP events, and no VT-d faults. The golden RM client, global GR
buffers, GSP and shared DMA pool remain pinned even on success.

The x86-64 no-std check and PIC/PIE release build passed. GPU ELF SHA-256
is `f96cfa1cb80254d88033acc518a8cd4e01cfa6bbd825bfadd9781e87551fc9d8`.
Only `servers/sexgpu-nv` differs from accepted v203; 26 other boot files are
unchanged. Signed v204 image SHA-256 is
`18c1f624258520a20de01e2eb51a4e9b7084b4e89ab59e415176768f60b813ca`.
`sexos-release verify` accepted version 204. On the x17, slot B accepted
version 204 and the one-time NVIDIA boot completed. The golden VAS `RM_FREE`
reply identified client `0xc1d00002` and VAS `0x90f10000`; CHRAM remained
`0x00000000` after the quiet window. The golden channel, child channel/VAS/root
had already been freed in the prescribed order. The golden RM client, global
GR buffers, GSP, and shared DMA pool remain retained. The NVIDIA preflight
reported zero drained VT-d faults and no page-zero reads. This proves this
specific clean retirement step, not a graphics draw or GPU reset.

The raw x17 Tether log is archived privately in `xirtus/sexosdotfiles` commit
`2181e30`, `sexos/evidence/x17-ga104/2026-12-03-fresh-ladder/v204-serial.log.gz`.
Its uncompressed SHA-256 is
`1401eb9b22c7f567732137d740fbebbfd4dcc8a5759f2e87a2ce12a9ea887a6d`.
