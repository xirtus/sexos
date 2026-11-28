# 2026-11-28 One launcher on Super

- x17 report (version 21): tapping Super opened the old text "APPS / ACTIONS" palette and the
  Control Hub docked beside it, so it looked like two launchers at once.
- Super alone and Super+D (`WmAction::Launcher`, also hot corners and the Settings launcher
  shortcut) now open Spotlight with the Control Hub docked: one launcher with search, app grid,
  calculator, typed quick controls (`wifi off`, `vol 50`, `dark`, `lock`...) and the hub.
- The palette's commands are Spotlight tiles in the System category (`LaunchTarget::Command`,
  by palette name): Shut Down, Restart, Sleep, Restore/Minimize/Zoom Window, Desktop Overview,
  Notifications, Privacy, brightness, power profiles, battery charge modes. They sit after every
  app in `CATALOG`, so the default grid stays apps; type to find them. The Shell runs them through
  the palette's own executor (`launcher_command` -> `palette_execute_from_key`).
- The classic text palette (Voyeur file results, window rows) moved to Super+Shift+D
  (`WmAction::CommandPalette`) and no longer gets the hub docked beside it.
- Any other Super chord closes Spotlight first, as it already did for the palette.
- Gates: launcher_search, notifications and voyeur QEMU gates open the palette with
  Super+Shift+D; window_manager_gate expects `[shell.spotlight] open=1` on a Super tap.
