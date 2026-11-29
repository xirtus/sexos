# 2026-11-29 Pointer moves coalesced in sex-app

- Symptom (x17 test 54/54b): cursor stutters/strobes over GUI apps (Tether app, Tatami
  sidebar), not over text Spindle. #880 cleared by bisect (54b still bad).
- Cause: apps sent a whole-window frame per pointer move. Tether set `dirty` on every event;
  Tatami repainted on each hover flip (sidebar hit gaps; fixed separately in #892).
- `sex_app::Window::poll` (and so `next`, `next_within`) folds pointer moves already queued
  behind a move into the newest one; the first non-move event is held, order kept.
- Tether: fixed in #920 (3c23e2a1); Tatami in #892.
- Still open: Display's cursor should not wait behind app frame uploads/composition.
