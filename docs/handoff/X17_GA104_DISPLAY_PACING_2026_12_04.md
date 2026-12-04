# x17 GA104 live desktop pacing: cursor capture and next measurement

The v298 boot's 1080p desktop mirror was live, but its short boot log is not a
steady-motion frame-rate test. `nvidia.hdmi.pace` reported 14 published frames
over 5,242 ms, with a 2,383 ms maximum interval. The GPU consumer intentionally
waits indefinitely for a changed CPU frame; an unchanged desktop therefore
inflates both values without proving a dropped frame. For those 14 frames, the
logged totals were 84 ms CE2 upload, 51 ms producer wait, 13 ms sink check,
and 136 ms flip handling. The remaining wall time cannot be assigned to a
GPU stall from this receipt alone.

During boot, `display.frame.cost` recorded 30–86 ms 1080p renders. The slow
samples were startup/window decoration: the `decor_split` pixel pass reached
163,924 kcycles in the 86 ms frame. This is a compositor cost, but this capture
does not show how often it occurs during sustained video. Gemini's SIMD work
exists in `next-wave/w44-l3-zero-reboot-gate`; that branch replaces large parts
of `sexdisplay` and removes this NVIDIA snapshot module, so it is not a direct
cherry-pick into the current GPU integration branch.

## Cursor-only CPU improvement

`Store::last_damage` advances only when published Intel front pixels change.
The snapshot publisher already used `(last_damage, cursor)` to avoid publishing
an unchanged image, but every cursor move still copied and compared the entire
1920×1080 front. When `last_damage` is unchanged, the new code restores the
old cursor rectangle and draws the new rectangle, touching at most two
clipped sprites. Overlap is resolved to the new cursor's final pixel before
change detection. Desktop content changes still take the original full-copy
path; GPU CE2 upload and the shared-memory ABI are unchanged.

A standalone host check compiled the exact `copy_changed` and
`copy_cursor_delta` function bodies and compared full-frame output across
origin, overlapping, bottom-right clipped, and cursor-removal cases: 2/2
checks passed. On this Mac, 100 cursor moves took 23.95 ms through the full
copy and 0.051 ms through the delta path. This is a CPU microbenchmark only;
it is not an x17 FPS measurement. The `x86_64-unknown-none` SexDisplay check
with `diagnostic-nvidia-desktop-snapshot` passed. Periodic snapshot receipts
now include capture ticks, whether the delta path ran, and `last_damage`.

## Next x17 gate

Use a signed image with the rebuilt Display and the known-good live 1080p CE2
GPU module. With a deterministic moving clip on the laptop and LG, collect at
least 30 seconds of `[display.frame.cost]`, `[display.nvidia.snapshot]`,
`[nvidia.hdmi.pace]`, `[nvidia.hdmi.input]`, and `[nvidia.hdmi.prefetch]`, plus
GPU/VT-d fault receipts. Separate idle intervals from frames whose source
generation changed. Compare p50/p95/p99 capture, upload, request-to-capture,
and present intervals with the same scene before and after this change. The
cursor microbenchmark alone does not qualify video cadence or 60 fps HDMI.

Source evidence: `servers/sexdisplay/src/frame_output.rs` increments
`last_damage` only when the published rows changed; `nvidia_snapshot.rs`
owns the single immutable BOOT frame; `servers/sexgpu-nv/src/hdmi_prepare.rs`
waits for a changed frame in `stage_desktop_snapshot`.
