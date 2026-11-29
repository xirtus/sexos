# 2026-11-29 Moan Studio: Save, Save As and Open

Andreas asked how to save a project in Moan Studio; it had no way to. Now the File menu
has New Project (Ctrl+N), Open… (Ctrl+O), Save (Ctrl+S) and Save As… (Ctrl+Shift+S), KDE
style; Save on an unsaved project asks where, like Save As.

- **Format** `.moanstudio` (`apps/moan-studio/src/project.rs`, magic `MOANSTU\x01`,
  version 1, FNV-1a over the body): tempo, cycle, master and stereo-out levels, selected
  track, and per track its name, kind, colour, instrument, effects, send, mute/solo,
  volume, pan, MIDI notes and audio (48 kHz stereo i16). Host tests round-trip it and
  refuse damaged, foreign and newer files.
- **Not the old `.moan`.** The older Moan app's `MOANPRJ` format is built on its clip
  and effect model (moan_core Track/Clip, effect configs), which Moan Studio doesn't
  have; mapping between them would lose most of either. A converter can come later.
- **Files.** The Files app's picker chooses the place (`sex_app::files::pick`). A save
  writes `NAME.part`, removes the old file and renames, so a failed save keeps the old
  project; if only the picked name may be written it removes the old file and writes the
  new one in its place. It never overwrites in place, since in-place overwrites broke
  /bin files on the x17 today. `[moan.studio.saved] bytes= via=part|replace`.
- The window title shows the project's name (it holds 16 bytes).
