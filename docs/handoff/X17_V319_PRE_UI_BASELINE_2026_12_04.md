# x17 v319: accepted pre-UI baseline

Signed SexOS v319 is the last accepted x17 NVIDIA build before the next UI merge. Its image SHA-256 is `05c8f28c81eb7a58e417bca9dd31254e3fd451bba3a0b6aaea419b2957a243c2`. It overlays only `servers/sexbell` on accepted v318; the FAT inventory comparison found no other changed path. The normal A/B trial reached the desktop and accepted v319. A separate one-time NVIDIA boot then completed GSP initialization and LG HDMI desktop output.

On that NVIDIA boot, Bell opened the GA104 HDMI route with valid LG ELD. `volume outputs` showed four outputs, including index 3 `HDMI monitor`. After `volume output 3`, the user heard both the test beep and Stream Tube video audio from the LG. A follow-up check still showed the HDMI route and output. The raw session log and receipt are in private `sexosdotfiles` at `sexos/evidence/x17-ga104/2026-12-04-v319-pre-ui-baseline/` (commit `042f33f`).

The Bell source fix is `9712edb94`: a temporary `crash_log::RETRY` no longer retires the HDMI route. v318 lost the route after opening it, but its close record is unavailable, and v319 did not log a retry. Thus the hardware run proves restored audio, while the exact v318 retirement trigger remains unconfirmed.

## Next image

Build the next combined UI/media image as **v320 or higher** from `codex/image66-media-restore` (or merge that branch into the newer UI source). Keep v319 as the accepted fallback. The branch restores the shared fullscreen Shell protocol, Qupid controls and scaling, Kaleidoscope top-level HTML video fullscreen, Stream Tube 0.1.8 native playback, and the Bell fix. Qupid and Kaleidoscope passed Image66 QEMU fullscreen gates; Stream Tube and Bell passed target release builds and focused host tests. These media changes have **not** yet been installed on the x17.

Build Shell, Display, Bell, Qupid, web, and Stream Tube from the merged source. Replace persisted `/bin/qupid`, `/bin/web`, and `/bin/streamtube` where present: `/bin` takes precedence over the bundled program store. On the first v320 NVIDIA boot, verify the four-output HDMI mixer, sound, mirrored desktop, and fullscreen enter/restore in all three apps before advancing the larger UI wave.
