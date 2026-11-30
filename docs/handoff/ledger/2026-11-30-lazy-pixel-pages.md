# Lazy pixel pages (programs without a fixed window count, stage 3)

Plan: "Programs without a fixed window count" (approved by Andreas 2026-11-29), stage 3.

## What changed

- BOOT gives every program row two whole-screen pixel pages on any machine. The
  program's writable view and Display's read-only view get address space and page
  tables at BOOT, and no page is present (`boot_memory::empty_view`).
- `kernel/src/pixel_pages.rs`: the first not-present touch of a pixel page, by the
  program or by Display, takes one zeroed frame from the program frame pool and maps it
  in both views (program: present, writable, user, NX, row key; Display: present, user,
  read-only, NX, Display key). The hook sits beside `service_stack::commit` in the page
  fault handler and in the syscall user-buffer check.
- When a program row's run retires, `pixel_pages::release` clears both views' leaves,
  does one shootdown after dropping its lock, and gives every frame back
  (`[pixel.pages.release] target= pages= free_pages=`).
- A program past the memory floor is refused a page (its fault goes on to its pager as
  before). Display is never refused (`program_frames::take_past_floor`), so a window
  presented without being painted cannot kill Display.
- Removed: `pixel_region::ROOMY_BYTES`, `SMALL_MACHINE_ROWS`, the half-page small
  machine layout, and Shell's `roomy_machine` row filter. `region_for_screen` takes
  only the screen size.
- Kernel line budget 24,600 to 24,700 (row in docs/DESIGN_GUARDRAILS.md).

## Memory

Before: every row's region was backed at boot (two screens per row on a roomy machine,
so about 16 MiB per row at 1080p, for rows nobody opened). Now a closed or unopened row
costs only its page tables, and an open window costs the pages it actually paints.

## Proof wanted on the x17

Open and close several programs (Tatami, Moan, Polyamour, Tether GUI); each close
should print `[pixel.pages.release]` with pages > 0, and free memory in Control Hub
should return after closing. Windows should draw as before, at any size.
