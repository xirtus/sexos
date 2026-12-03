# Current x17 GA104 fresh compute image ladder

All eleven signed images are staged locally under
`/tmp/sexos-handoff-20261130`. Each has host verification and awaits its
physical GA104 pass in the recorded handoffs. QEMU covers the firmware
framebuffer fallback. Preserve the Void R535 export, then require a
successful physical receipt at each listed boundary before moving to the
next image in a fresh GPU epoch. v182 comes before v181 because it stops
at golden C56F ALLOC, while v181 continues to golden promotion.

| Order and physical stop | Integration source commit | Signed image SHA-256 | Verification |
| --- | --- | --- | --- |
| [v179 fresh VAS handoff](X17_GA104_SEQUENCER_GUARD_IMAGES_V179_V180_2026_12_03.md) | `0c67dae6fe74f00bdbb6387c77a378ff917e4d29` | `0379e327d103a127fb0ffffdbd99fa1933760117b13b14e3f31c69789d6d8966` | Host verified, physical pending |
| [v182 golden C56F ALLOC](X17_GA104_FRESH_C56F_V182_2026_12_03.md) | `1bf6e4c77a7bd733ef9507e051e5084863c7808a` | `ef7b1a4a3bb1be3853be83159fcf54feef9bd95bca2dc214d4a3091723bf20ef` | Host verified, physical pending |
| [v181 golden PROMOTE_CTX and C797 init](X17_GA104_FRESH_PROMOTION_V181_2026_12_03.md) | `89c8f5e70a49316e93d0e1b4cbdf4c5b19018829` | `b37ea2217c255a4a1b14a46c3276276ab64a443356dbdbdb1f1fcaab8946cf5d` | Host verified, physical pending |
| [v183 ordinary C56F ALLOC](X17_GA104_FRESH_COMPUTE_C56F_BIND_V183_V184_2026_12_03.md) | `99b6c7c42dc1f4a96a9443ca060dcb07a2febe29` | `95c2893cd5d643371ca21745c99d613c3aa8397f690b47e40d3a45bf3199ac53` | Host verified, physical pending |
| [v184 ordinary BIND](X17_GA104_FRESH_COMPUTE_C56F_BIND_V183_V184_2026_12_03.md) | `99b6c7c42dc1f4a96a9443ca060dcb07a2febe29` | `b0db77aa1b9e7a7559cd4eb2cc9b1e343b5785bd5f1206bb7891cea354d9b320` | Host verified, physical pending |
| [v185 ordinary SCHEDULE](X17_GA104_FRESH_COMPUTE_SCHEDULE_V185_2026_12_03.md) | `1784cfd557a517a8eed18a43e36a11267711ff80` | `f832c469a227662d94fede7a564bf00b796f948cecef439a2cda655712ec8f27` | Host verified, physical pending |
| [v186 ordinary PROMOTE_CTX](X17_GA104_FRESH_COMPUTE_PROMOTION_V186_2026_12_03.md) | `a0fd2938ded675cba76c0ebb4fba4221b111e110` | `b67204fd6a8380b0dedf8bd2471ac11279fc268947f7bcdfd1cd9e872bc54bcf` | Host verified, physical pending |
| [v187 ordinary C7C0 ALLOC](X17_GA104_FRESH_COMPUTE_C7C0_V187_2026_12_03.md) | `b855bea462fac61e6cc16da2e5dbd95bfe289587` | `12bde252fcb9953c4d3a68e0d7784d5952339b0d6c76b9d6f410e5b1283f75ca` | Host verified, physical pending |
| [v188 ordinary USERD/CHRAM observation](X17_GA104_FRESH_COMPUTE_USERD_V188_2026_12_03.md) | `9a31f3d6e638e43646f4217f12465b98799fc7e3` | `3de80d87406e09bc6091c877d88d6edd0b5826f6775852fda329a4b2252907fd` | Host verified, physical pending |
| [v189 ordinary no-submit token RPC](X17_GA104_FRESH_COMPUTE_TOKEN_V189_2026_12_03.md) | `4d8846b1201d6728b112300462f7ba6cdabedbda` | `f20f28f92e0fdc7973873b1a5388318a98910bd8d780f5c3876fa38b50b38867` | Host verified, physical pending |
| [v191 fresh shader-free C7C0 control](X17_GA104_FRESH_COMPUTE_CONTROL_V191_2026_12_03.md) | `0ff32888ce50a4277740b248fe0ec125343b2cf6` | `71647fdc75129713ad468667db6215e1a7c5ea49443e3b3ac5298497dae30d1a` | Host verified, hardware submission pending |

v189 parks after the fresh-child token RPC with the C7C0 object and backing
retained. v191 is host-staged and requires the physical v189 pass before
deployment. The separate graphics branch runs from physical v186 through
v190 allocation to the [v192 C797 no-op fence](X17_GA104_FRESH_GRAPHICS_CONTROL_V192_2026_12_03.md).
[Submission evidence and follow-on physical criteria](X17_GA104_FRESH_C7C0_DISPATCH_EVIDENCE_2026_12_03.md)
