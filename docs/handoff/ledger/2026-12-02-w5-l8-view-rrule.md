# Wave 5, Lane 8 — View Image Transforms/EXIF & Dreamroot Calendar RRULE

- **Branch**: `next-wave/w5-l8-view-rrule`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Write Scope**: `apps/view/`, `apps/calendar/`, `docs/handoff/ledger/2026-12-02-w5-l8-view-rrule.md`

## Summary of Changes

1. **View (`apps/view/src/transforms.rs`, `apps/view/src/main.rs`)**:
   - Added `#![no_std]` + `alloc` `RgbaBuffer` with checked buffer validation (`RgbaBuffer::new`, `zeros`, `get_pixel`, `set_pixel`) and lossless RGBA pixel-buffer transforms: `rotate_90_cw`, `rotate_180`, `rotate_270_cw`, `flip_horizontal`, `flip_vertical`, `transpose`, and `transverse`.
   - Added TIFF/EXIF Orientation tag `1..=8` canonicalizer (`apply_exif_orientation`) with explicit `TransformError::InvalidExifOrientation` rejection for out-of-range tags.
   - Added viewport pan/zoom math (`Viewport`, `fit_to_window` with aspect-preserving centering and optional upscaling, cursor-anchored `zoom_around_cursor` with `[min_zoom, max_zoom]` clamping, and `clamp_viewport`).
   - Registered `mod transforms;` in `apps/view/src/main.rs`.
   - Added 7 host unit tests (`rustc --edition 2021 --test`).

2. **Dreamroot Calendar (`apps/calendar/src/rrule.rs`, `apps/calendar/src/main.rs`, `apps/calendar/src/views.rs`)**:
   - Added `#![no_std]` + `alloc` Gregorian date primitives (`Ymd`, `Weekday`, `is_leap_year`, `days_in_month`, civil/day conversions, ICS date parsing).
   - Added RFC 5545 `RRULE` parser (`parse_rrule`, `parse_exdates`) supporting `FREQ=DAILY|WEEKLY|MONTHLY|YEARLY`, `INTERVAL`, `COUNT`, `UNTIL`, `BYDAY` (including ordinal prefixes such as `1MO` and `-1FR`), `BYMONTHDAY`, and `WKST`.
   - Added bounded date-window expander (`expand_rrule`) honoring `EXDATE` exclusions, `COUNT`, `UNTIL`, `max_instances`, fast-forwarding for unbounded rules, month-end clamping (e.g. Jan 31 -> Feb 28/29 -> Mar 31), and leap-year Feb 29 clamping.
   - Added sweep-line overlapping-event conflict detector (`AgendaEvent`, `Conflict`, `find_conflicts`, `conflicting_event_ids`) and wired conflict indicators (`[conflict]`) into the agenda side panel in `apps/calendar/src/views.rs`.
   - Added 9 host unit tests (`rustc --edition 2021 --test`).

## Verification Results

- `rustc --edition 2021 --test apps/view/src/transforms.rs`: **PASS** (7/7 passed)
- `rustc --edition 2021 --test apps/calendar/src/rrule.rs`: **PASS** (9/9 passed)
- `cargo check -p view --target x86_64-sex.json -Z build-std=core,alloc`: **PASS** (0 warnings in `view`)
- `cargo check -p calendar --target x86_64-sex.json -Z build-std=core,alloc`: **PASS** (0 warnings in `calendar`)
