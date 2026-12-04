# x17 GA104 media and HDMI audio, 2026-12-04

## Proven on hardware

- Signed v271 produced a visible rainbow-bar image on the LG from a verified
  3840×2160 VRAM surface. The driver reported `P2160p30` with advancing
  scanlines. The TV's own timing readout was not captured; 4K60 is not proven
  in SexOS. Linux's earlier R535 capture did drive this LG at 4K60.
- Signed v273 restored the live 1080p60 RTX desktop after v272's Display
  snapshot feature mismatch. The CE2 uploader passed full first-frame readback
  and continued A/B flips. Qupid's FFmpeg build scaled a 320×200 clip to its
  window with narrow aspect-preserving side bars. A subsequent Qupid build
  retained the final frame after EOF, and the user confirmed F entered
  borderless fullscreen. The shell reported the tiled window again after
  exit. Video double-click and the on-screen button have not been physically
  qualified.
- Signed Stream Tube 0.1.4 played a public YouTube video directly on the x17
  with the Mac bridge stopped. It selected H.264 video plus AAC audio,
  presented a 960×540 picture, and reached frame 1800 at 30,030 ms with
  `pcm_played=1440786`. The user confirmed picture and laptop audio. This is
  one native video qualification, not broad YouTube or 4K support.
- Signed v276 rebuilt Shell and Display from the same Spotlight catalog. The
  user confirmed Stream Tube appears and launches in Spotlight. The v274
  attempt had updated only Shell; Display still painted the old catalog.
- Signed v276 also admitted the RTX audio function `10de:228b` to Bell's extra
  slot without moving the laptop audio card. Its HDA controller replied with
  `GCAP=0x4405`, version 1.0, and an advancing `WALLCLK` after a bounded
  reset. Codec 0 returned vendor `0x10de009e`. Three display pin nodes
  (`4`, `6`, `7`) were found, but each reported `present=0`, `eld_valid=0`.
  Bell restored controller reset; no bus mastering or DMA was enabled. HDMI
  audio is not yet working.
- Signed v277's read-only R535 I2C diagnostic found the connected LG and
  stopped on a reply-size mismatch (`change_mask=0x2000`) at the first scanned
  port. It made zero writes. No SCDC value or SexOS 4K60 link is proven.

## Next hardware gates

1. Accept a bounded R535 I2C returned count without weakening envelope
   checks, find exactly one port whose EDID matches the active LG, then read
   SCDC `TMDS_CONFIG`. Keep writes disabled until that bus map is proven.
2. Relate the active HDMI SOR/connector to a specific NVIDIA HDA pin. Require
   presence, valid ELD and 48 kHz stereo capability before allocating a
   separate slot-160 DMA pool and interrupt. Then prove silent 48 kHz output
   with advancing LPIB and no DMA fault, followed by an audible LG tone.
3. Physically check Qupid's video double-click and fullscreen button. Keep
   native Stream Tube qualification separate from the Mac bridge fallback;
   exercise seeking, quality switching, longer videos and source formats.

Raw serial captures, SHA-256 manifests, exact image hashes, and the package
hash are in private `sexosdotfiles`, commits `3ba78b5`, `3643cdc`, `65dac0c`,
`2214d5d`, `4d59259`, and `684d074`. All source changes are on
`codex/ga104-compute-graphics-integration`.
