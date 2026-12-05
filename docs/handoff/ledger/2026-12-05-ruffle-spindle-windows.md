# Ruffle: menus for Spindle (and other incarnation) windows

x17 v344: a right click in the everyday Spindle showed no menu. The Shell found a
menu's window only through `program_participant`, which takes catalog Programs
alone; Spindle (and Quil, Kaleidoscope) incarnations are other catalog apps, so
every menu from them was refused (`reason=no_window`), and Spindle has no
in-window fallback.

Now `ruffle_glue::program_window` also takes the live custody row that owns the
focused/hovered window for that pd and task. "Used just now" also counts the
person's last key or button press in that window (Shell sees every press),
since Spindle's input doesn't travel the APP_INPUT path that marks CLIP_TOUCH.

Gates now press the PC Menu key as QEMU's `compose` qcode (ruffle_gate too).

In-window fallback menus (sex-textedit, sex-egui text edit) named their shortcuts
"⌘X"; the program fonts have no ⌘, so x17 showed "?X". They now say "Ctrl+X",
as KDE Plasma does.
