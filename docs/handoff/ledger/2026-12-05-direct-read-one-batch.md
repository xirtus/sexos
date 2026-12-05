# 2026-12-05 Direct reads: one batch per request; PCIe link speed in the boot log

Thread "Make x17 disk reads and saves fast".

x17 v353, `sweep disk` on a 1.9 GB file: SexDrive's 4 MiB batches (32 commands of
128 KiB, zero-copy into the loan) took about 1.07 s per GiB of their own time, so
the drive side runs near 950 MiB/s. Each batch needed about 31 waits: completions
came back one at a time, roughly 130 us apart, although 32 were in flight.

- `sex_pdx::fs::DEVICE_RUN` (32 MiB): Files sends a direct read (`BLOCK_READ_DEVICE`) of
  side-by-side blocks as one call up to a whole `fs::DIRECT_MAX` request, and
  SexDrive moves it as one batch, refilling commands as others finish. Before, the
  queue drained to empty every 4 MiB and each run cost one IPC round trip. Reads
  through the block buffer keep `BLOCK_MAX_RUN`.
- `[pci.aspm]` boot lines now end with `gen=cur/cap width=cur/cap` for each link:
  950 MiB/s at queue depth 32 looks like a link that trained low (one lane, or
  Gen 1), which no driver change can beat.
- Host test: `a_loaned_read_longer_than_one_run_refills_the_queue_in_one_batch`.
