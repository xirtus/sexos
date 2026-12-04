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
- v278 and v280 showed R535 I2C reads return eight bytes per request, but
  none of the candidate ports matched the active LG EDID. Both standalone
  diagnostics also logged page-zero VT-d faults beginning before the I2C
  scan. The SCDC path is therefore stopped. Source analysis traced the fault
  to the standalone feature omitting the GA104 flush-page boot prerequisite;
  `71eabca25` adds that prerequisite and a zero-fault gate, but it still
  needs hardware verification. v279's restored HDMI desktop had no such
  fault record.
- v281 halved CE2 upload submissions from 34 to 17 per 1080p frame, with
  full first-frame VRAM readback and no recorded VT-d faults. Sustained upload
  time remained roughly 8–15 ms, so the isolated two-tick upload was not a
  sustained frame-rate result.
- v282 published the active LG HDMI ELD through R535 `0x731144`. Bell found
  NVIDIA codec pin 4 present, ELD-valid, and capable of 48 kHz stereo;
  R535 accepted audio-enable `0x731150`. The GA104 HDA controller reported
  four output streams and an MSI vector. Bus mastering and DMA remained off,
  so HDMI sound is still pending. Compact pacing receipts measured about
  24–30 desktop frames per second during sustained activity, including
  50–85 ms worst gaps after startup. Per-frame sink identity RPCs consumed
  about 5–6 ms and are the next measured optimization target.
- A separate Stream Tube 0.1.5 ELF reached genuine borderless fullscreen on
  the x17. Native playback hit an audio HTTP 403 at byte offset 1,048,576;
  refreshing the YouTube player URL resumed briefly but the same offset
  failed again. Independent byte-range tests matched Googlevideo GVS
  Proof-of-Origin enforcement for the Android/iOS source profiles. A source
  without that requirement still needs x17 verification.
- v283 reduced full R535 sink identity checks to the first frame and roughly
  once per second, while retaining per-frame HPD and fault checks. Measured
  sink-check work fell from about 300–350 ticks to 9–16 ticks per 60 frames.
  Receipts ranged roughly 31–36 flips per second in their better windows,
  but include deliberate idle intervals when the desktop had no damage;
  they do not establish a sustained moving-video frame rate.
- v284 restored the GA104 flush-page boot prerequisite in the standalone
  SCDC probe. It recorded `page_zero=0`, `overflows=0`, and no VT-d fault
  window. Each candidate I2C response was eight plus eight all-zero bytes,
  identical across ports and both address conventions. The DDC control path
  is still unproven; no SCDC writes were made. Source review then established
  that R535's `bufsize` is the requested width, not a returned count. The
  zeroes may simply be the unchanged zero-initialized request buffer;
  `133bb2591` seeds a sentinel and rejects an untouched reply.
- The x17 user confirmed a separate Stream Tube 0.1.6 ELF enters real
  fullscreen and hides the playback controls after five idle seconds. The
  installed executable was replaced for persistence testing. A public iOS
  Producer source has passed Mac byte-range tests beyond 1 MiB; its x17
  >60-second playback gate is still pending.
- Stream Tube 0.1.7 passed that native x17 gate: both H.264 video and AAC audio
  returned HTTP 206 ranges beyond byte 1,048,576, and decoded picture plus
  played PCM advanced beyond 160 seconds. The user confirmed the picture kept
  moving. The Mac bridge had no listener on port 8797. This qualifies one
  public video and source profile, not every YouTube format or 4K.
- v285 gave the RTX HDMI codec a distinct 256 KiB DMA pool. After the routed
  ELD and R535 audio-enable gates, Bell started a bounded zero-filled 48 kHz
  stereo stream and observed LPIB advance from 0 to 148. It quiesced the
  controller, disabled R535 audio, cleared PCI bus mastering, and recorded no
  VT-d faults. It stopped at the first advancement; sustained audible output
  is still unproven.

## Next hardware gates

1. Verify the flush-page and VT-d guard on hardware, then find exactly one
   R535 I2C port matching the active LG EDID and read SCDC `TMDS_CONFIG`.
   Keep writes disabled until the bus map and fault-free boot are proven.
2. Test a short LG tone after v285's silent DMA launch proof, then build a
   persistent HDMI PCM route for apps. Keep the laptop HDA pool separate and
   resolve per-requester IOMMU isolation before permanent concurrent output.
3. Investigate desktop-producer idle gaps and serial copy/flip work until
   sustained motion reaches the 60 Hz LG mode without long frame gaps.
4. Physically check Qupid's video double-click and fullscreen button. Keep
   native Stream Tube qualification separate from the Mac bridge fallback;
   exercise seeking, quality switching, longer videos and source formats.

Raw serial captures, SHA-256 manifests, exact image hashes, and the package
hash are in private `sexosdotfiles`, commits `3ba78b5`, `3643cdc`, `65dac0c`,
`2214d5d`, `4d59259`, `684d074`, `7137fe5`, and `282df52`. All source changes are on
`codex/ga104-compute-graphics-integration`.
