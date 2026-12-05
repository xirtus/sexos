# Service restart keeps up to 4,096 pages per service

Date: 2026-12-05

`kernel/src/service_restart.rs` `MAX_PAGES` 2,048 to 4,096 (8 MiB to 16 MiB of writable
and stack pages per restartable service, which is the whole 16 MiB slot a service image
may fill). Display had reached 2,042 of 2,048, and a larger Display build panicked BOOT
with `SERVICE_RESTART_PAGES`. Cost: about 470 KiB more kernel static memory (13 services
at 16 bytes a page, plus the pending swap table). No code line added.
