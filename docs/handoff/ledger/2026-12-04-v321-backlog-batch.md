# 2026-12-04: the v321 backlog batch lands on master

The x17 ran signed image v321 (branch `claude/project-thread-o35tfp-x17` at
596c28737, run 47333276761) and passed the OTA thread's checks and Andreas's
own (Save/Open through Loom, dark first frame, video fullscreen, Ctrl+C/V/W,
tether off/HOST). This batch takes the backlog part of that image onto master.

In: #853 #858 #861 #862 #900 #901 #904 #911 #913 #920 #924 #928 #929 #930
#932 #943 #950 #965 #967 #968 #969 #976 #978 #979 #980 #981 #982 #1023 #1027
#1048 #1071, the held sexdrive ioq bit-scan patch, the image fixes (mic picker
ops 16/17, sof.pack and NVGSP.PAK in limine, self-wait pins), and #957's
non-editor commits (session restore of shown runs only, Whorl tether healing
and title, wild native-build sources).

Left out, each needs its own rebase onto the megawave port (#1052), which
landed after the image was cut:
- #957's line editor and KDE keys: master's megawave port brought another line
  editor (vi mode, rc file, multi-line). They should become one editor that
  keeps the KDE keys proven on the x17 (Ctrl+C copy, Ctrl+V paste, Ctrl+W
  closes the tab).
- #945's ODS chart writer: master has the megawave ODS chart writer.
- #975 (already out of the image), #1050 (not in the image), quiet boot (#1075)
  and Codex's RTX/media work (#1020/#1081 line).

Merge choices: Loom's Save/Open (#911) keeps Ctrl+O in Assuit, Spreadeagle and
Vellum; the megawave status-line Open prompt stays in the code but no key opens
it. Vellum's Loom dialogs reload through master's `pending_pdf`. Files keeps the
Loom window (#900); the megawave live filter and Preview pane are not wired into
it yet.
