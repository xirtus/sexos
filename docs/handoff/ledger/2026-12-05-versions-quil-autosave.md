# Revision history stage 3: Quil autosaves, Ctrl+S keeps a version

- Quil (`crates/quil-ui`): a named document that fits in memory saves itself 2 s after
  the last edit, or every 30 s while typing goes on (`App::autosave`, called every pass
  of Quil's loop), through `Host::save_document(.., auto)`, which apps/quil sends to
  `sex_app::files::save_document` (Files keeps the replaced text as a version;
  autosaves at most one version per 10 minutes). Ctrl+S saves the same way as a version
  by hand. Untitled tabs and lazily read big files wait for Ctrl+S; closing a saved
  document no longer asks. Logs `[quil.code.autosaved] path= bytes= hash=`.
- Hosts without versions (quil-ui's MemHost by default) keep the old save path and never
  autosave; host tests cover both.
- `sex_app::doc::Autosave` (same 2 s / 30 s rule) and `doc::autosave_on()` for the other
  document apps; Tatami's switch comes with the Versions browser.
