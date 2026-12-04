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
- v286 queued a short HDMI tone and Bell reported clean teardown and PCI bus
  mastering off. The user **did not hear it** on the LG. Its last-token
  completion receipt did not prove that a sustained stream reached the sink.
- v287 kept the GA104 flush-page guard and recorded zero RTX VT-d faults. A
  sentinel-filled legacy `NV2080_CTRL_CMD_I2C_READ_REG` request came back
  untouched, so the driver stopped before interpreting its bytes. That API
  does not provide a proven SCDC read path on this board.
- v288 created a fresh graphics RM client/device/subdevice and VAS with
  successful R535 status and zero observed VT-d faults. It recorded the
  context-image mapping plan and raw control request/reply, but the reserved
  PDE readback stayed zero. A later R535 source audit established that this
  zero is expected: the control adopts supplied page-table levels without
  copying entries or writing that PD1 slot. No graphics channel or draw was
  submitted. The next bounded gate is a fresh golden C56F allocation-only
  test; see `X17_GA104_V288_FRESH_VAS_READBACK_2026_12_04.md`.
- v289 allocated R535 `NV40_I2C` (`0x402c`) and inventoried the x17 ports.
  Ports 3, 4, and 5 reported DDC capability, with zero transactions or
  writes. v290 then read EDID over those ports and matched the active LG
  uniquely on port 5. A read-only SCDC `TMDS_CONFIG` byte returned `0x00`.
  Both runs had zero observed RTX VT-d faults. This proves a usable bus map,
  not 4K60 or a successful SCDC write.
- v291 played a 1.5-second HDMI tone that the user **heard on the LG**. Bell
  recorded 48 periods submitted, 45 retired, 46 completion interrupts and
  an advancing final LPIB with zero observed RTX VT-d faults. The software
  gate rejected the run because three periods were still queued at its
  bounded stop. Those periods represent ordinary continuous playback; the
  v292 diagnostic removes that mistaken empty-ring requirement and prints a
  compact stream/pin/error receipt. On the x17, v292 again produced a tone
  heard on the LG. Bell recorded 48 submitted, 45 completed, LPIB 122028,
  RUN set, `status=0x20`, sticky errors `0x00`, pin sense `0xc0000000`
  (present and ELD-valid), and `stream_qualified=1`. The RTX VT-d counters
  remained zero in the sampled boot phases. Persistent app audio is separate.
- v293 gave the RTX HDA function `01:00.1` an isolated VT-d DID 6 with only
  its dedicated `0x4301` 256 KiB pool. Bell opened a persistent route at GPU
  epoch 1 after R535 audio-enable and ELD verification. Spindle listed the LG
  as output 3; `volume output 3` selected it. The user confirmed **Stream Tube
  audio played through the LG**. This proves app PCM to HDMI on this boot.
  Same-boot GPU reload, hotplug retirement, longer playback, and simultaneous
  laptop-plus-HDMI selection still need physical checks.
- v294 stopped before an SCDC write: R535 returned status 87 on the final
  `GET_CONNECT_STATE` because the EDID inventory had already closed its
  `DISPLAY_COMMON` handle. It made no sink write. v295 reopened that object
  only for the final connection/EDID check, closed it, then used the uniquely
  matched LG DDC port 5. The sink changed `TMDS_CONFIG` from `0x00` to `0x03`,
  read back `0x03`, and restored/read back `0x00`. Sampled RTX VT-d faults
  and overflows were zero. This proves SCDC write/readback/restore on the x17,
  not a 4K60 display link. The first 4K60 pattern remains held until the
  1080p/4K30 fallback clears bits 0–1 before enabling the low-rate source.
- v296 re-ran the persistent HDMI route with the output-selection fix.
  `volume output all` listed the laptop speaker, headphones, other jack, and
  LG HDMI output as playing. The command succeeded; physical sound from each
  output was not independently confirmed. The isolated GA104 HDA DID and
  epoch-1 Bell route were present. The first bounded 4K60 pattern is signed as
  v297. The user was away for the beep, so simultaneous physical sound is
  unobserved.
- v297's first NVIDIA boot selected `P2160p60` from the LG EDID, wrote and
  verified a 3840×2160, 594 MHz rainbow-bar surface in VRAM, matched DDC
  port 5, wrote SCDC `0x20` from `0x00` to `0x03`, reread `0x03` before first
  UPDATE, and completed source publish with advancing scanlines. The user
  reported **visible rainbow bars on the LG**. Sampled RTX VT-d faults and
  overflows were zero. The post-link read of SCDC `SCRAMBLER_STATUS` `0x21`
  returned `0x00`, which means the sink reported its scrambler status clear
  at that instant. The LG menu did not show an exact resolution, but its Game
  Optimizer reported 60 fps while the rainbow bars were visible. The logged
  594 MHz is the requested mode, not an independently measured pixel clock.
- v298 returned to `P1080p60` desktop and first cleared sink SCDC `0x20`
  from `0x03` to `0x00`, rereading `0x00` before source publish. The user saw
  the desktop and the LG Game Optimizer again reported 60 fps. This validates
  the low-rate fallback after the 4K60 test.
- v299 repeated the 4K60 bars with read-only post-link observations. SCDC
  `(0x20, 0x21, 0x40)` was `(3, 0, 65)` at 5 ms, `(3, 1, 65)` at 254 ms, and
  `(3, 1, 79)` at 1004 ms. Thus the sink reported scrambling active and all
  three TMDS channels locked by one second. The observed raster-wrap period
  was 17 ms with a millisecond tick (about 59 Hz). HPD remained asserted and
  sampled RTX VT-d faults were zero. This supports a working 4K60 link;
  independent physical pixel-clock measurement and sustained desktop use
  remain untested.

## Next hardware gates

1. Promote the observed 4K60 link to a sustained desktop path and measure
   frame pacing over moving content. Keep post-UPDATE failure state
   quarantined until source idle is proven; HPD wake/retraining is a separate
   gate. Independent physical pixel-clock evidence remains desirable.
2. Check the persistent app route on a long playback, controlled GPU reload,
   monitor unplug/replug, and simultaneous laptop-plus-HDMI output. Confirm
   route retirement never releases DMA before HDA quiesce.
3. Investigate desktop-producer idle gaps and serial copy/flip work until
   sustained motion reaches the 60 Hz LG mode without long frame gaps.
4. Physically check Qupid's video double-click and fullscreen button. Keep
   native Stream Tube qualification separate from the Mac bridge fallback;
   exercise seeking, quality switching, longer videos and source formats.

Raw serial captures, SHA-256 manifests, exact image hashes, and the package
hash are in private `sexosdotfiles`, commits `3ba78b5`, `3643cdc`, `65dac0c`,
`2214d5d`, `4d59259`, `684d074`, `7137fe5`, `282df52`, `ef40109`, and
`e0c11c9`, `3304e43`, `5aedae0`, `9313a1d`, `afd0fa1`, and `4fdd546`
(v297-v299). All source changes are on
`codex/ga104-compute-graphics-integration`.
