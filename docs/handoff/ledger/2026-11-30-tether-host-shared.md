# 2026-11-30: /system/tether.host, the tether's computer for every program

Vegavis (and others) need the address of the computer the x17 is tethered to (Zebra,
model servers) without the person typing it. A program's "/" is its own folder, so
Spindle's /data/tether.conf was out of reach.

- `sex_pdx::fs::TETHER_HOST` = `/system/tether.host`, one line `host[:port]\n` (the same
  text as tether.conf; the port is the tether's, a program adds its own service port).
- Files: every program may STAT and READ `@/system/tether.host` (`TETHER_HOST_SPELLED`),
  that path only, nothing else under /system; writes stay Spindle's.
- Spindle autoconf writes it when tether.conf is read at boot and when `tether HOST`
  saves tether.conf (`[spindle.autoconf.saved] which=3`).
- Readers: std `std::fs::read_to_string("@/system/tether.host")`; no_std
  `sex_app::files::read` on the same spelling. Absent file: no tether host known.
