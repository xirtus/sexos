# 2026-11-29 Moan Studio: sound lead follows the frame rate (scratchy sound on the x17)

Andreas heard Moan scratchy again on the x17 (test 49) and suspected a 44.1 vs 48 kHz mix-up.

**Not a rate problem.** Every part of the path is 48 kHz: `moan_core::RATE`, the program's
sound ring (`RATE_HZ` 0 = 48 kHz, so Bell takes its no-resample path) and the HDA stream
(`FORMAT_48K_S16_STEREO`, `[bell.sound.ready] rate=48000` in the x17 tether log).

**Cause.** `apps/moan-studio` mixes sound only inside its egui `update`, once per UI frame,
and topped the ring up by at most 6144 frames (128 ms) per frame. Below about 8 frames a
second the ring drains faster than it is filled; Bell then plays partial periods and
silence, which sounds like crackle. The earlier scratchy fix (87c334d2, 2026-11-27) only
raised that cap from 2048 to 6144 frames, so a heavier desktop or a bigger window on the
x17 brought it back.

**Fix.** `AudioFeed` in `apps/moan-studio/src/main.rs` measures the real time between UI
frames and keeps the ring `lead` ahead of what Bell has played: three frame gaps, at least
250 ms, at most 1 s (the ring holds about 1.3 s), shrinking 5 ms a frame once frames speed
up. Every 5 s while sound plays it logs
`[moan.studio.audio] lead_ms= gap_max_ms= dry=` (`dry` = frames that found the ring empty).

**Check on the x17.** Play the demo project; `dry` should stay 0 and `gap_max_ms` shows how
slow frames are. If `gap_max_ms` is above ~330 the lead hits its 1 s cap and the real fix is
moving mixing off the UI thread.

## Same day: Moan Studio would not open, and a skip each loop

- **8 MiB stack starved the heap.** `apps/moan-studio/build.rs` (#848) linked an 8 MiB
  stack. The kernel reserves a program's stack out of the same arena as its heap
  (`kernel/src/app_resources.rs`: growth fails once `first+want+1+stack_pages >
  arena_pages`). In a launched program row (5,458 pages) that left ~7 MB of heap after
  1,659 code pages, and Moan's startup (synthesised vocal, demo audio, egui) ran out: the
  failed allocation aborts with no panic and no exit word, at a point that varies. Now
  2 MiB (Quil uses 1 MiB). A panic hook now puts `[moan.studio.panic]` on the record.
- **Broken /bin overwrites.** On the x17, overwriting a /bin file in place left damaged
  entries (six programs had size-0 entries that failed stat). Replace a program with
  delete, then write, then stat. That is a Files/sexfs bug of its own.
- **Sound clock drives the playhead.** The playhead advanced by frame time and, at the loop
  end, reset the sound position to 0 while a quarter second was already queued from
  elsewhere (and it started at beat 16 while sound started at beat 0): a jump each loop.
  Now the sound position wraps at the loop end itself, the playhead shows what is heard
  (write head less `pending`), and a playhead the person moves makes the sound jump there
  (`skip`). The synth's tone also keeps turning while a note fades out (no DC thump).
