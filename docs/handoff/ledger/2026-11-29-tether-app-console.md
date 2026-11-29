# 2026-11-29: the Tether app does what the Tether script does (console RPC)

Ask (Andreas): everything the text tether script can do, in the Tether app, so it can be
used alone; a lost Spindle window must not strand a staged update again.

- New RPC `console` (tether-proto, Full Control; MCP `sexos_console`): one command line for
  the system console (Whorl), handed through Files' console desk (#888's CONSOLE_ASK /
  CONSOLE_TAKE), run as if typed, output and exit code back. The app waits up to
  `timeout_ms` (120 s default, 300 s max); the bridge gives it a 330 s floor.
- Files lets the system-installed Tether (`/data/tether`, `is_system_tether`) use the desk
  and nothing else a `+launch` terminal may. Its lines go through
  `sex_pdx::console_remote::remote_refused` (graft/install ... go, format, mkfs), the same
  words the Spindle tether refuses; `[files.desk.remote]` / `[files.desk.remote.refused]`.
- App chat: `/run LINE` or `$ LINE`, `/update URL`, `/restart`, `/hw TEXT`.
- Built on #888 (desk) and #916 (Codex, --caller). Host test: tests/console_remote.rs.
- Not yet proven on the x17.
