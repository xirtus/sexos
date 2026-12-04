# x17 extended desktop input

Signed v263 displayed one 1920×1080 SexDisplay snapshot on the LG through
the RTX 3070. The 34 strips and matching hash establish delivery of one
desktop generation. The laptop continued to accept input. The hardware
receipt is in [the v263 report](X17_GA104_V208_HDMI_SCANOUT_2026_12_03.md#v263-real-desktop-snapshot-physically-visible-on-lg).

## Ownership on v263

| Component | Production path | Responsibility |
| --- | --- | --- |
| SexInput | `servers/sexinput/src/main.rs`, `normalize_pointer_report_v1` and pointer outbox | Emits absolute tablet coordinates or relative deltas, then button transitions, to Shell in order. Touchpad motion follows the same relative route. |
| Silk Shell | `servers/silk-shell/src/main.rs`, `apply_rel_pointer`, `process_abs_tablet`, `send_cursor_checked`, `hit_test_at` | Owns the single pointer, buttons, focus and global hit testing. Sends the cursor surface's coordinates through `OP_SURFACE_UPDATE`. Reuses both high words for trace data. |
| Window manager | Same file, `InteractionState`, `drag_move_focused`, `move_surface_by`, `clamp_position` | Captures the surface ID at grab time. Movement uses that ID through release. Move, resize, tiling, zoom and snap use the one BOOT desktop rectangle. |
| Spaces and tabs | `servers/silk-shell/src/space_slide_glue.rs` and `layouts_glue.rs` | Edge dwell can carry a drag into another virtual Space. A single tab can float its frame. A multi-tab pointer drag reorders within the source strip. Keyboard ungroup allocates another frame and currently requires Idle. |
| SexDisplay | `servers/sexdisplay/src/main.rs`, `draw_cursor_z_top` and `FRAME_OUTPUT` | Composes one scene into one primary store. Intel may display the cursor with its own hardware plane. Its pixels then live outside the published front. |
| NVIDIA presenter | `servers/sexdisplay/src/nvidia_snapshot.rs` and `crates/sex-pdx/src/nvidia_desktop_strip.rs` | PD1 holds a private immutable copy while PD53 consumes bounded strips. The publisher completes once. BOOT geometry via `crates/sex-pdx/src/display_boot.rs` describes only the primary. |

## First shell increment

Both normalized relative input paths give window capture the distance the
seat actually moved after clipping. An accepted absolute sample establishes
the same seat used by the next relative sample. Later absolute samples use
the current seat for displacement and duplicate detection. The legacy
USB button handler leaves geometry movement to normalized HID motion.

The host window-manager suite exercises diagonal clipping, repeated motion
against a hard edge, reversal, mixed device coordinates, and crossing x=1920
in both directions on a proposed 3840×1080 logical rectangle. The latter
exercises coordinate arithmetic only. The first increment still derives
its runtime dimensions from the primary BOOT display.

## Bringing the second viewport online

1. Prove repeated HDMI image presentation and cursor updates while Intel
   keeps making progress. Keep the global seat bound to the primary during
   mirror mode. Account for the Intel hardware cursor plane when choosing
   between a local software cursor and a dedicated HDMI cursor.
2. Have PD1 advertise a committed topology generation to the registered
   shell over their existing authenticated IPC relationship. For each
   output describe a stable ID, mode, logical origin and dimensions,
   and present readiness. For a first equal-scale layout, place Intel at
   (0,0) and HDMI at (1920,0), each 1920×1080. Choose that layout only after
   both outputs have usable per-output rendering and presentation. A frozen
   snapshot, an EDID or a successful IPC enqueue alone cannot establish
   readiness. A revision change or PD restart invalidates older descriptors.
   Shell needs metadata. Pixel backing belongs to PD1, and GPU presentation
   remains under PD53's existing typed grants.
3. Render a single global scene through each output rectangle. Intersect
   surface, damage and cursor footprints with each viewport and subtract
   its origin before addressing its local pixel store. Give each output
   independent frame publication, cursor damage and present state.
   On cursor migration, retire the old image, hide the Intel cursor plane
   when appropriate, and show the new output-local position. A frame
   straddling the seam must have the same surface ID and complementary
   clipped regions on both displays. Keep capture and lock-screen policy
   applied to every enabled output. Activate extended input bounds only
   when the new viewport is ready to show the seat.
4. Feed relative motion into the joined layout. Keep absolute devices
   mapped to their associated output unless configured for the desktop.
   Move a floating frame in global coordinates using the original grab offset.
   Keep the same captured surface across a seam until release or destruction.
   Base maximize, tile and snap on the chosen output's work area. An interior
   seam must allow transit without edge carry into a virtual Space.
   A lost output must re-home the seat and stranded frames on the primary,
   clear stale capture or complete a defined migration, and retire its cursor.
5. For frame tabs, resolve the dragged surface ID at press, validate both
   frames and destination capacity before modifying membership, then reuse
   the existing take/insert and tab-info paths on release. Preserve focus
   and handle destination destruction, full frames and cancellation. Dropping
   on free space can allocate one floating frame for the existing surface.
   A browser's internal tab requires a separate app-level tear-off action.
   Keyboard focus cycling can keep one global order in the shared Space.

## Acceptance on the two screens

Use distinct content on each output. Move the cursor from x=1919 to x=1920
and back with a release on either side. Verify the destination-local
coordinates, that the old cursor clears, and that only one seat owns focus.
Drag a uniquely identified window partly across the seam, change keyboard
focus while holding it, then release on the LG. Check both clipped portions,
the original captured surface ID and post-drop application hit testing.
Exercise same-strip reorder, cross-frame tab drop and free-space tear-off.
Repeat with the external output removed during a grab, stale topology
events, the lock screen, and a saturated HDMI transport while Intel input
continues. These hardware checks are pending.
