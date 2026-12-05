# The kernel keeps the newest 1 MiB of the log (was 64 KiB)

Date: 2026-12-05

`sex_pdx::crash_log::LOG_TAIL_BYTES` 64 KiB to 1 MiB. `hw` reads the first 512 KiB of the
log and the newest `LOG_TAIL_BYTES`; anything between was unreadable. On the x17 (v344,
v350) program records ([web.*], Ruffle, [files.pick.shown]) were logged but had left the
64 KiB window by the time `hw` ran, so x17 proofs could not see them. Cost: 960 KiB more
kernel static memory. No code change; Spindle's `hw` uses the same constant.
