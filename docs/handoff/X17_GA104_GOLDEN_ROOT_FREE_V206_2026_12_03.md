# x17 GA104 golden GR root FREE: signed v206

The [v205 result](X17_GA104_GOLDEN_ROOT_FREE_V205_2026_12_03.md)
stopped before root FREE because the identity guard examined the child RM
tree. v206 carries the original golden tree into the teardown and checks its
ready identity before sending the exact root `RM_FREE` request. The reply,
250 ms quiet window, CHRAM, GSP events, and VT-d faults remain mandatory
postflight checks. All DMA and GSP backing remain retained.

The x86-64 no-std check and PIC/PIE release build passed. GPU ELF SHA-256 is
`758264b86eaa0c82852897887338485807f61e26935786f7ab6516a3536a3c8c`.
Only `servers/sexgpu-nv` differs from accepted v205; 26 other boot files are
unchanged. Signed v206 image SHA-256 is
`dde576d97fb5e03c0edc3c6831361a71cf82143bc2562bec33bb7d6c18b35516`.
`sexos-release verify` accepted version 206. The x17 accepted slot B as
healthy and the one-time NVIDIA diagnostic completed. The root `RM_FREE`
reply identified client and root `0xc1d00002`; CHRAM stayed `0x00000000`
after the quiet window. GSP and the shared DMA pool remained retained.
This proves clean golden-client retirement after a completed C797 control
packet, not shader work, a draw, GPU reset, or release of the DMA pool.

The raw x17 Tether log is archived privately in `xirtus/sexosdotfiles`
commit `6961102`,
`sexos/evidence/x17-ga104/2026-12-03-fresh-ladder/v206-serial.log.gz`.
Its uncompressed SHA-256 is
`c3f27b84683e76cc3f5726f681d408345bf0e610093826060cfbc754b6e92985`.
