# x17 GA104 golden GR channel observation: signed v202

Signed v201 physically completed the shader-free C797 packet, stopped its
ordinary child C56F, and received identified `FREE` replies for the child
object, channel, VAS, and root. The shared DMA pool and the separately owned
golden GR client remained pinned. The [v201 receipt](X17_GA104_FRESH_LADDER_PHYSICAL_V179_V201_2026_12_03.md)
does not report the golden channel's CHRAM state after child teardown.

The default-off `diagnostic-graphics-gr-fresh-golden-observe` feature repeats
the v201 ladder with fail-closed reply and postflight checks. It then reads
the pre-reserved golden GR0 CHID 0 through the discovered runlist geometry,
checks GSP events and VT-d faults, and logs one `golden_observe` receipt. It
does not stop or free that channel, unload GSP, reset the GPU, or release DMA.

The x86-64 no-std check and PIC/PIE release build passed. The GPU ELF SHA-256
is `fc64549d94b4b5b132ff894dd45f0b27759287de2087c8ec2313d92ccb6f0f4c`.
The image overlays only `servers/sexgpu-nv` on the physically accepted signed
v201 image; 26 other boot files are unchanged. The signed v202 image SHA-256
is `a1e9f80164fdb04fff2c241b074fb0135208844757f1ccdb8c619ca64bb8a56a`.
`sexos-release verify` accepted version 202. The image is staged at
`/tmp/sexos-handoff-20261130/x17-v202-graphics-golden-observe`.

## Physical result

The x17 accepted v202 in slot B, reached the NVIDIA desktop, and kept Tether
connected. The C797 no-op reached `GET=PUT=1` with fence `0xc7970001` and
unchanged guard `0x513ba710`. STOP changed the ordinary child CHRAM from
`0xc6` to zero; all four child `FREE` replies identified their requested
object, channel, VAS, and root handles. The new post-root GSP event and VT-d
checks passed. The golden GR0 channel `0xf1f00000`, fixed CHID 0, read back
`CHRAM=0x00000000` after child root teardown. It had no GPFIFO submission.

The raw 514,383-byte Tether session SHA-256 is
`a2cb092dc5866b786f552236daeb2d87ed788423e252baa55268901e1c43c4dc`.
It is archived privately in `xirtus/sexosdotfiles` commit `3e9fec6`, with
the gzip hash and byte counts in the manifest. The shared DMA pool remains
IOMMU mapped and pinned; this read-only result does not free the golden
channel or qualify a GPU reset.

The next bounded gate can request an identified `FREE` for the empty golden
channel, then separately retire its VAS and RM client. Each step must keep
the global GR context buffers and DMA backing pinned until GSP unload and a
qualified reset prove the generation cannot reference them.
