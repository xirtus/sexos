# 2026-12-04: graft wording follow-up, and the partition lock speaks first

Follow-up to 2026-11-29-graft-replaces-install.md, now that #884 and #888 have merged:
the lines held back to stay clear of them say "graft" too (Tatami "Graft completed. Reboot
to start SexOS.", the storage fact "grafting changed it", sexfiles "Grafted. Reboot and
pick SexOS…", "A package may not graft over the system program …", and the updater's
"not started from a grafted slot").

`graft replace N` naming one of SexOS's own partitions on a SexOS disk now answers "That
partition is protected…" instead of "Something is in the way: SexOS is already on this
disk" (crates/sex-disk plan(): the lock is checked before Exists). Seen on the x17 in test
54b; host test installs_beside_windows_without_touching_it asserts Invalid.
