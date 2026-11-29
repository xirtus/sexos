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
- **Loom is the Save As and Open window** (Finder/Dolphin style, folders and the name
  filled in), through `sex_app::files::pick`, the call `sex_app::doc::save_as_target` /
  `open_target` (#911) wrap. A stopgap in-app name box was tried first because the picker
  never appeared on the x17 and Save As hung; #911 has Shell bring Loom up for the
  request, so the stopgap is gone. Moan Studio needs a system with #911 for Save As and
  Open to show. A save writes `NAME.part`, removes the old file and renames, so a failed
  save keeps the old project; it never overwrites in place (in-place overwrites broke
  /bin files on the x17). `[moan.studio.saved] bytes=`.
- **Dialog titles.** `install_geist_fonts` replaces the font set, so the shared
  `SemiBold` family the Heading style names was gone and egui window titles drew as
  empty boxes; Heading now uses the app's proportional font.
- The window title shows the project's name (it holds 16 bytes).
