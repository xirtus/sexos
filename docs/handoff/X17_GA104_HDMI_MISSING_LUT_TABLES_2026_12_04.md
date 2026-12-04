# GA104 HDMI: solid colour screen = colour tables missing from VRAM

Review finding on the v238-v258 HDMI runs (2026-12-04, host analysis only;
nothing here ran on the x17).

## Finding

The replayed R535 second-stage packets (`scanout.rs`, feature
`diag-r535-second-stage-parity`) contain two colour table bindings:

| Channel | Methods | Data in the replay | Meaning |
|---|---|---|---|
| C67E window | `0x440, 0x444, 0x448` | `0x00040508`, global handle, `0x000208e0` | `SET_ILUT_CONTROL` (size 1029, DIRECT10), `SET_CONTEXT_DMA_ILUT`, `SET_OFFSET_ILUT` = VRAM `0x208e000` |
| C67D head 0 | `0x2280, 0x2284, 0x2288, 0x228c` | `0x00040509`, `0xffffffff`, global handle, `0x000209a0` | `HEAD_SET_OLUT_CONTROL`, FP norm scale, `HEAD_SET_CONTEXT_DMA_OLUT`, `HEAD_SET_OFFSET_OLUT` = VRAM `0x209a000` |

In Linux those two addresses are Nouveau's own LUT buffers. Nouveau fills
them through a CPU mapping (`nv50_lut_load` calling `wndwc57e_ilut_load` and
`headc57d_olut_load`), so the 8,232 table bytes are in no push buffer and no
RPC record. The capture could not show them. SexOS replays the methods, but
no code writes a table: `0x208e000` and `0x209a000` are not reserved, and
there is no LUT writer anywhere in `sex-gpu-nv` or `sexgpu-nv`.

The display therefore looks every pixel up in whatever bytes are at those
two addresses. Each 8-byte table entry is `u16 R, u16 G, u16 B, pad`.

## It explains every observed screen

- **v239 solid purple.** Scanout was at `0x2090000`, so the OLUT address
  `0x209a000` was inside the test image (row 5). The ILUT at `0x208e000`
  was unowned, most likely zero, so every pixel became input 0 and the
  output was OLUT entry 0: the two pixels at image offset `0xa020`
  (row 5, column 648 at pitch 7680). With eight 240-pixel vertical bars
  that is the cyan bar, stored as `0x0000ffff`. Read as a table entry that
  is `R=0xffff, G=0x0000, B=0xffff`: purple.
- **v240-v250 solid white.** The only change in v240 was the alpha byte,
  now `0xff`. The same entry becomes `R=0xffff, G=0xff00, B=0xffff`: white.
  One changed byte in the image changed the colour of the whole screen,
  which a real scanout of eight bars cannot do.
- **v251-v258 solid black.** The image moved to `0x2200000`. `0x209a000`
  is now unowned memory (the sync page is only `0x2090000..0x2091000`), so
  the table is zeros and every output is black. This is the "coupled
  address change" noted in the v251 report.
- **v256-v258 CRC does not change across the flip.** With a constant table
  the compositor, raster and SOR CRCs are the same for any image. The flip
  itself is probably fine.

The window fetch, image context, offset, pitch, format and both notifiers
may already be correct. The picture is being thrown away after the fetch.

## Fix

`crates/sex-gpu-nv/src/display_lut.rs` (this branch) builds both identity
tables exactly as Nouveau v6.13 does when no user LUT is set, including
`fixedU0_16_FP16` for the window table; five host tests pin the layout.

Wiring, in the owner (`DisplayVram` + `hdmi_prepare.rs`), same pattern as
the CRC page:

1. Reserve two `display_lut::RESERVE_BYTES` (12 KiB) page-aligned extents in
   host-owned VRAM, disjoint from scanout, sync, CRC and instance.
2. Before the first window PUT, write three pages each with
   `display_lut::fill_page(Kind::WindowInput | Kind::HeadOutput, page, ..)`
   through PRAMIN and read every page back.
3. In `encode_route` replace the two captured constants:
   `Method(0x0448, display_lut::offset_word(ilut.addr)?)` and
   `Method(0x028c, display_lut::offset_word(olut.addr)?)`. Keep the control
   words and the global handle; the whole-FB context already covers them.
4. Log both extents and one readback word per table next to the bar
   readback.

Cheaper one-boot discriminator if wanted first: send `Method(0x0444, 0)` and
`Method(0x0288, 0)` (Nouveau's `ilut_clr`/`olut_clr`). With no table bound
the bars should become visible, possibly with wrong brightness. That would
confirm the cause, but C57 needs the identity tables for correct colour
(`ilut_identity`/`olut_identity` are set for this class), so step 1-4 is the
real fix.

The LG capture's 4K start and SCDC path are a separate question and are not
needed to explain a solid screen at 1080p60.

## Sources

- Nouveau v6.13 `dispnv50/lut.c` (`nv50_lut_load`), `wndwc57e.c`
  (`wndwc57e_ilut`, `wndwc57e_ilut_load`, `fixedU0_16_FP16`,
  `wndwc57e_ilut_set`), `headc57d.c` (`headc57d_olut`, `headc57d_olut_load`),
  `wndw.c` (`nv50_wndw_atomic_check_lut`, `ilut_identity`).
- NVIDIA R535 `clc57e.h` / `clc67d.h` method offsets.
