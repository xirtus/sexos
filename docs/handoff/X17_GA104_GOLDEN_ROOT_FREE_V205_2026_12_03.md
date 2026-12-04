# x17 GA104 golden GR root FREE: signed v205

SexOS v204 physically proved golden channel and VAS retirement after the
completed child C797 control packet; see the [v204 result](X17_GA104_GOLDEN_VAS_FREE_V204_2026_12_03.md).

The default-off `diagnostic-graphics-gr-fresh-golden-root-free` feature checks
the exact golden RM client identity, frees root `0xc1d00002`, requires a
correlated reply, a 250 ms quiet window, zero CHRAM, no GSP events, and no
VT-d faults. It retains global GR buffers, GSP, and the shared DMA pool.

The x86-64 no-std check and PIC/PIE release build passed. The GPU ELF SHA-256
is `1bf1381ebe19578def6df2907a46621d29564fa4cab9755d5877e450405c5ff7`.
Only `servers/sexgpu-nv` differs from accepted v204; 26 other boot files are
unchanged. Signed v205 image SHA-256 is
`11d04670e80e3f01d82aaf5c6649314fe1e817432deba678b1bc7f4fc2867e2f`.
`sexos-release verify` accepted version 205. The x17 accepted slot A as
healthy and reached the NVIDIA diagnostic. The golden channel and VAS were
freed, but the new root guard stopped before sending `RM_FREE`: it inspected
the already retired child tree instead of the golden tree. The result was
`stopped phase=root_identity`; the golden root, GSP, and DMA backing remained
retained. The corrected v206 path passes the golden tree as a distinct owner.

The raw x17 Tether log is archived privately in `xirtus/sexosdotfiles`
commit `84a52b4`,
`sexos/evidence/x17-ga104/2026-12-03-fresh-ladder/v205-serial.log.gz`.
Its uncompressed SHA-256 is
`70df168a3fa66352a09db989520e2800339cb5f475b127c826e5df4d9acad2d5`.
