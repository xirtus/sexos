# Polyamour: no full-window present for pointer moves that change nothing

On the x17 (test 54), Andreas saw the system cursor stutter over Polyamour.

Every pointer move that survived coalescing ran `app.frame`. It then sent the whole window to Shell, even when hover, tooltips and the view had not changed. That gave Shell one full-window frame to composite per move.

- `Painter::digest`: a fast 64-bit digest of the frame (size plus pixels).
- SexOS loop (`apps/polyamour/src/main.rs`): a `Move` is not presented when its frame digest equals the last frame's. Ticks, keys, clicks, wheels and resizes are always presented.
- Tests: `digest_sees_any_pixel_and_the_size` and `hovering_over_the_3d_view_draws_the_same_frame`.
