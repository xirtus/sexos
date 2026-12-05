# 2026-12-05: Qupid no longer freezes every few seconds

On the x17 (v343, NVIDIA HDMI boot) a 1080p60 H.264 clip played full screen froze for
about 3.9 s in every 4.9 s: the HDMI driver waited up to 3.9 s for a new desktop frame,
then got ~59 frames in the next second. The cycle matched Qupid's resume save, which ran
every 5 s inside the playback loop: `files::write` of `qupid-resume.txt` is a remove,
create, write and rename, each a Files commit, and the loop (decode, keys, drawing)
waited for all of it. Stream Tube, which saves no resume point, never stalled.

- Where a video was left is saved when it pauses, closes or ends, never while it plays.
  `[play.resume.saved]` now says how long the save took (`took_ms`).
- A picture that is already late when a newer one is due is skipped (at most 100 ms
  without drawing), so after a hiccup Qupid catches up instead of showing a burst of
  stale pictures. `sex_media::Player::behind` tells it.
- `[qupid.fps]` every 5 s of play: fps (x100), the stream's rate, shown, dropped late,
  dropped while Display was busy, time in `Player::step` and its longest call, and the
  latest a picture was shown. `[qupid.fps.total]` at the end. `[qupid.stall] ms=` names
  any loop turn over 100 ms.
- scripts/play_playlist_gate.py looks for the save from the pause.
