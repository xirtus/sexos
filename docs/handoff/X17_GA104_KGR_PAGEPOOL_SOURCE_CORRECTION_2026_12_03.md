# GA104 R535 KGR PAGEPOOL source correction

The x17 v154 GR preflight parsed KGR source `0x12` as promote ID 4
(`PAGEPOOL`). NVIDIA's pinned R535 `ctrl0080fifo.h` instead assigns
`GRAPHICS_PAGEPOOL=0x0d` and `GRAPHICS_PAGEPOOL_GLOBAL=0x12`. Nouveau v6.13
iterates the KGR source array in ascending source-ID order and selects
`GRAPHICS_PAGEPOOL`, so its promotion array places ID 4 before PATCH ID 2.
The accepted v6 R535 child promotion confirms that order on this GA104:
`[0,4,2,3,5,6,9,10]`. SexOS v160–v162 sent
`[0,2,3,4,5,6,9,10,11]` and derived ID 4's size from source `0x12`.

The source ID and ordering are a concrete bug. They do not alone prove why
R535 returned status 31 for SexOS golden promotion, because the v6 capture
contains child promotions, not the golden request. The v8 golden oracle must
compare the nine-entry request/reply and VAS tree. The v154 log contains only
the *decoded* KGR entries, not all 25 raw source slots; it cannot establish
the x17 value at `0x0d`. Its `11,780,608` total and 131,072-byte PAGEPOOL
reading must not be reused as hardware facts.

The parser now reads `0x0d` and keeps the ascending Nouveau order. The child
plan identifies MAIN and PATCH by their source-backed positions (`0` and `2`)
and derives the private/global split from KGR metadata rather than index.
Host fixtures use an explicitly modeled 131,072-byte PAGEPOOL solely to test
allocation and alignment. The next x17 run must log the raw 1,600-byte KGR
reply or at least both source slots `0x0d` and `0x12`, with the pinned R535
firmware/module identity and full control status, before submitting another
golden request. Keep all GR backing pinned if that request fails.

Sources: [NVIDIA R535 engine IDs](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/ctrl/ctrl0080/ctrl0080fifo.h#L168-L194),
[Nouveau R535 KGR iteration and promotion](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/gr/r535.c#L121-L205),
[accepted v6 trace](data/x17_r535_ventoy_v6/README.md),
[v154 decoded receipt](data/x17_v154_gr_preflight.txt), and
[v160 exact request](data/x17_v160_gr_request.txt).
