# x17 GA104 golden GR channel FREE: signed v203

Nouveau v6.13 R535 frees its temporary golden C56F immediately after the
3D-class initialization, then releases its VMM mappings and instance memory:
[`r535_gr_oneinit` lines 1869–1928](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/gr/r535.c#L1869-L1928).
SexOS v202 physically observed the corresponding fresh golden channel at
GR0 CHID 0, CHRAM zero, after the separately owned child client was fully
retired. Its temporary C797 initialization object had already returned an
identified `FREE` reply. See the [v202 result](X17_GA104_GOLDEN_CHANNEL_OBSERVE_V202_2026_12_03.md).

The default-off `diagnostic-graphics-gr-fresh-golden-free` feature repeats
the accepted child sequence, requires the read-only golden CHRAM to be zero,
then requests `RM_FREE` of golden C56F `0xf1f00000` under client
`0xc1d00002`. An exact handle reply, 250 ms quiet window, zero post-free
CHRAM, no GSP events and no VT-d faults are required before reporting
success. The golden VAS, RM client, global context buffers and shared DMA
pool remain pinned in all outcomes.

The x86-64 no-std check and PIC/PIE release build passed. The GPU ELF
SHA-256 is `eac6fab71b649c495600701500f9f1726ff384d705377da10b18002a8d4d709f`.
The overlay changed only `servers/sexgpu-nv` from physically accepted v202;
26 boot files remain unchanged. Signed v203 image SHA-256 is
`47c4b50c71d6dcd072a2c036d5a8869e35f11d59d294b3879bdcfed24d4085ca`.
`sexos-release verify` accepted version 203.

## Physical result

The x17 accepted v203 in slot A and reached the NVIDIA desktop. The child
C797 control again completed and the child root teardown passed. The golden
channel was empty before `FREE`; the R535 reply identified client
`0xc1d00002` and channel `0xf1f00000`. After a 250 ms clean window its
CHRAM remained `0x00000000`. GSP event and VT-d checks passed, and the live
`hw iommu.fault` filter returned no fault lines. The golden VAS, RM client,
global GR context buffers, GSP and shared DMA pool remain pinned.

The raw 516,411-byte Tether session SHA-256 is
`9fb1ba05b297218df41d2b88572ed3c88817e52651e5c52c70aaf25b5934cc16`.
It is archived privately in `xirtus/sexosdotfiles` commit `be1e9b7` with
the deterministic gzip hash in the manifest. This is a channel-retirement
result, not a VAS, GSP-unload, reset or DMA-reuse result.
