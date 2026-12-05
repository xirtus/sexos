# 2026-11-30 The Shell's main.rs is split into area modules (no behaviour change)

Why: `servers/silk-shell/src/main.rs` had grown to 29,533 lines. Every UI thread
edited it, every edit conflicted with the others, and about 45 gates and tests
read it by path, so moving anything meant re-pinning them. Plan item C2 of the
2026-11-30 agent week.

What changed:
- `main.rs` (3,204 lines) keeps the crate attributes, the `mod` list, the panic
  handler, `_start` (the event loop) and the startup inbox helpers.
- Everything else lives in `servers/silk-shell/src/shell/`, one file per area,
  43 modules listed with a one-line description each in `shell/mod.rs`: input,
  pointer, click, focus, drag_resize, hit_test, frames, frame_tabs, tiling,
  wm_glue, surfaces, display_client, scenes, overview, atlas, tray,
  notifications, bell, palette, launcher_glue, programs, power, capture,
  builtin_windows, linen_panel, quil_panel, collar, mesh, yarn, appearance,
  a11y_tree, layout_snapshot, app_io, app_lifecycle, app_surfaces, five
  `proofs_*` modules (the boot-time proofs), and `types`, `consts`, `state` for
  what several areas share. `shell/mod.rs` re-exports all of them, so code keeps
  naming items without a module path.
- No text inside any item changed. An item named from another file gained
  `pub(crate)`; types gained it with their fields. Nothing else.

Proof that it is the same program: `scripts/shell_split_check.py` compares the
compiler's MIR for the tree before and after. On master `236e25a3` (2026-12-03)
all 4,436 named items (6,242 bodies) match; three differ only in the printer's
closure numbering. The same held on each earlier master the split was
regenerated from, and on x17 test tree 57 against 57b. The
release binary is not byte-identical: with the default profile the compiler
partitions a multi-file crate differently, so text is 1.9% smaller (2,046,104
to 2,007,160 bytes). The build profile is unchanged.

Gates and tests:
- New `scripts/shell_source.py` is the one place that knows where Shell code
  lives. `flat(root)` is the whole Shell as one text (visibility dropped),
  `function(name, root)` one function by name or by `shell::<module>::name`,
  `files(root)` the list of sources for evidence hashes, `owner(needle, root)`
  the file holding a text, `copy(src, dst, old, new)` a mutated copy for a
  gate's own tests. Unit test: `scripts/tests/test_shell_source.py`.
- 28 gates and 10 of their tests that read `main.rs` now ask the helper. Per-function
  hash pins (for example `HELD_INPUT_FUNCTIONS` in `https_asset_gate.py`) did
  not change, because every function is recovered byte for byte.
- One re-pin: the Shell wait fingerprint in `check_self_wait.py` is now
  `wait-v2`, which groups wait lines by the function that holds them. It gives
  the same value for the old single file and the split tree, so moving a
  function between modules needs no new pin.
- `spec/pdx.sexspec` and `spec/uiir.sexspec` name the module file that holds
  each anchor; `check_architectural_truth.py` says where an anchor went if a
  function moves.

Where is my function?

    python3 scripts/shell_source.py where desktop_shortcut handle_hid_event
    python3 scripts/shell_source.py files

Carrying a branch written against the old single file:
1. Small edit (a few lines): merge master, take master's `main.rs` and
   `shell/`, find the function with `shell_source.py where`, make the edit
   again there. New `mod x;` lines and `_start` edits still go in `main.rs`.
2. Large edit: merge the last master commit before the split, take
   `scripts/shell_split.py`, `scripts/shell_split_map.py` and
   `scripts/shell_source.py` from master, run `python3 scripts/shell_split.py`
   on your tree (it produces the same layout from your `main.rs`), commit, then
   merge master. Conflicts are then inside the matching module files. Until
   master is merged, `python3 scripts/check_architectural_truth.py` names any
   spec anchor that still points at `main.rs` and the module it moved to.
3. A gate that reads Shell source: use `shell_source.flat(root)` or
   `shell_source.function(name, root)`, never `main.rs` by path, and put
   `shell_source.files(root)` in any list of hashed sources.

New code: put a function in the module for its area, or add a module to
`shell/mod.rs` (one `mod` line and one `pub(crate) use` line). Shared types go
in `shell/types.rs`. `scripts/shell_split.py` and `scripts/shell_split_map.py`
are the migration tool and its area table; they refuse to run on a tree that is
already split and can be deleted once the open branches have been carried over.

Not done here: the event loop still polls the way it did. Waiting on one v2
endpoint plus a bound notification (kernel pass 2 R1) is the next step, with
the kernel thread.
