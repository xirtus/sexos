# 2026-12-05: Backlog proven in x17 image v325

v325 (test/x17-325 a3b3c2ee) is v324 plus six patches from the open backlog. It booted
clean on the x17 over the tether: no route, grant or crash lines, all services up, open,
close and reopen work, the silkbar clock ticks (#1067), and sexacpi does not stall with
#1069's modules.

On master now: #1066 (Bell counts taken frames as played), #1067 (silkbar idle wake),
#1068 (cufflinks reconnect), #1069 (megawave server modules), #975 (Files grants survive
a Files restart) and the Spindle one line editor (megawave's editor with #957's KDE keys).

Merge notes: the megawave Bell DSP primitives are `servers/sexbell/src/audio_dsp.rs`,
because `dsp.rs` is the SOF built-in mics driver. sexacpi gets one more ACPI self-wait
cohort. The Term native-denial contract follows #975's `program_status`.

Still to check on the x17 by hand: HDMI sound without stutter (#1066), a bonded
Bluetooth device reconnecting after a reboot (#1068), Spindle's keys, and a Files
restart keeping a program's grant (#975).
