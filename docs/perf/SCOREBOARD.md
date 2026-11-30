# SexOS vs Linux Scoreboard

Automated head-to-head benchmark scoreboard from the GitHub Actions KVM CI lane (`-accel kvm -cpu host`, median of 3 runs).

- **Host CPU:** `GitHub Actions ubuntu-latest KVM runner (-cpu host)`
- **Acceleration:** `kvm (-cpu host)`
- **Linux baseline:** `Ubuntu runner kernel` (`tools/bench/linux/bench.c`, static `/init` in initramfs)
- **Aggregation:** Median of 3 independent runs (`scripts/bench_median.py`)

> Generated automatically by `scripts/bench_median.py --scoreboard-md docs/perf/SCOREBOARD.md --summary` in the `boot` job's KVM lane (`.github/workflows/ci.yml`). Numbers below await the first KVM CI run after this harness merges.

| Metric | Cores | SexOS (median of 3) | Linux Ubuntu (median of 3) | SexOS / Linux | Better | Notes |
|--------|-------|--------------------:|---------------------------:|--------------:|--------|-------|
| Syscall (`null_syscall`) | 1 (PKU) | — | — | — | ↓ lower | SexOS syscall 40 vs Linux `getppid` |
| IPC round trip (`ipc_roundtrip`) | 1 | — | — | — | ↓ lower | SexOS PDX `files::ping` vs Linux pipe |
| IPC round trip (`ipc_roundtrip`) | 4 | — | — | — | ↓ lower | 4-core KVM cross-core IPC vs Linux pipe |
| File create (`file_create`) | 1 | — | — | — | ↓ lower | SexOS Files vs Linux tmpfs/page cache |
| File create (`file_create`) | 4 | — | — | — | ↓ lower | 4-core KVM |
| File stat (`file_stat`) | 1 | — | — | — | ↓ lower | SexOS Files vs Linux tmpfs/page cache |
| File stat (`file_stat`) | 4 | — | — | — | ↓ lower | 4-core KVM |
| File read 4K (`file_read_4k`) | 1 | — | — | — | ↓ lower | SexOS Files vs Linux tmpfs/page cache |
| File read 4K (`file_read_4k`) | 4 | — | — | — | ↓ lower | 4-core KVM |
| App launch to first frame | 1 | — | — | — | ↓ lower | SexOS `jot` `[spindle.enter]`→`[jot.ready]` vs Linux headless `fork+exec` static ELF |
| Boot to desktop | 4 | — | — | — | ↓ lower | SexOS cold boot→painted desktop (`remote_ready`) vs Linux cold boot→`/init` (no DM) |
| Loopback TCP throughput | 1 | — | — | — | ↑ higher | `127.0.0.1` stream (SexOS 2 MiB vs Linux 16 MiB) |
| Idle wakeups per second | 1 | PENDING (kernel probe) | — | — | ↓ lower | Linux `/proc/stat` `intr/s` over 2 s; SexOS needs `OP_IDLE_WAKEUPS` |

## Methodology & Footnotes

1. **Syscall, IPC, File create/stat/read 4K:** Measured in TSC cycles per operation via `apps/bench` (`run bench`) on SexOS and `tools/bench/linux/bench.c` on Linux under identical QEMU `q35`, `-accel kvm -cpu host`, `512M` RAM, NVMe machine configs.
2. **App launch to first frame:** SexOS measures `jot` from `[spindle.enter]` to `[jot.ready]` (`scripts/program_start_gate.py`, 3 runs). The minimal Linux initramfs has no display server, so its baseline is headless `fork + execve("/init", ["--noop"]) + waitpid` (32 iterations per boot).
3. **Boot to desktop:** SexOS measures wall-clock ms from QEMU start to painted desktop (`[linen.fast_paint] ... remote_ready`, 4-core KVM, 3 cold boots via `scripts/boot_time_gate.py`). Linux measures wall-clock ms from QEMU start to `/init` first instruction (`boot_to_init`, 4-core KVM, 3 cold boots, no systemd/display manager).
4. **Loopback TCP throughput:** `127.0.0.1` TCP stream (SexOS `run +net bench tcp` 2 MiB via `sex_app::net`; Linux `bench.c` 16 MiB over `lo`).
5. **Idle wakeups per second:** Linux measures `/proc/stat` `intr` delta over a 2-second idle `nanosleep`. SexOS does not yet expose kernel `IDLE_USAGE` (HLT/MWAIT wakeup count) to ring-3; `run bench idle` reports ring-3 idle CPU % via `SYS_STATS OP_OVERVIEW`, and the required ~15-line kernel probe is specified in [`docs/handoff/2026-11-30-scoreboard-kernel-probes.md`](../handoff/2026-11-30-scoreboard-kernel-probes.md).
