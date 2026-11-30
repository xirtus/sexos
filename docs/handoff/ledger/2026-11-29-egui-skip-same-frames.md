# 2026-11-29 egui programs: no repaint for a frame that looks the same (Moan cursor stutter)

Andreas: Moan still felt broken on the x17, the pointer stuttering, as Polyamour did before #934.

- **Cause.** sex-egui's loop ran egui and painted and showed the whole window for every
  batch of input, pointer moves included, and Moan Studio asked for a new frame every
  16 ms even when stopped. A full window frame is ~45 ms on the x17, so the program was
  painting nonstop and pointer moves queued behind it.
- **sex-egui** (`Painter::paint_changed`, used by `run.rs`): the frame is tessellated, a
  64-bit digest taken over clip rects, textures, vertices, indices, scale, size and
  background, and when it matches the last frame shown (and no texture changed) nothing
  is painted or sent to Shell. Same idea as Polyamour's #934, here for every egui program
  (Moan Studio, Splicy Studio, ...). `[egui.same] skipped=` with trace_frames. Host test
  in crates/sex-egui/tests/frames.rs: a move over empty space is skipped, a hover isn't.
- **Moan Studio** asks for frames nonstop only while playing, recording or a Musical
  Typing voice sounds; otherwise every 250 ms (input still wakes it at once).
