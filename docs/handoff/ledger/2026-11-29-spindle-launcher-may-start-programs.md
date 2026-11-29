# 2026-11-29: Spindle opened from Spotlight / Control Hub / SilkBar may start programs

Andreas on the x17 (test 43): Spindle opened from the desktop said "this window may not
start programs" for `tether 192.168.1.177`. Only Spindle's `spindle` command (apps/spindle,
`submit_program_granted` with `+launch`) gave the terminal console relay authority; Shell's
own launches (`launch_named_program("spindle")` -> store OP by bare name) carried no args.

Fix (servers/sexfiles):
- `program_store::try_load`: a bare-name load of `spindle` from Shell (not a ticket, not the
  /media fallback) calls `fs_service::grant_terminal_launch`, which sets the run's args to
  `+launch`, exactly what the `spindle` command gives. Programs' own runs arrive as tickets,
  so a program still cannot hand itself relay authority (program_prepare refuses `+launch`
  unless the preparer holds it).
- `packages::RESERVED` adds `spindle`: no package may become /bin/spindle and inherit this.
- Host harness: scripts/desktop_recording_host_gate.sh extracts `grant_terminal_launch`;
  tests/recording_image_loader.rs stub `console_relay::GRANT_TOKEN`.

Needs a Files (image) update on the x17, not only /bin/spindle.
