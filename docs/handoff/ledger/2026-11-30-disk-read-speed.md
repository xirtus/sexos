# Large file reads: from ~60 MiB/s toward NVMe speed (2026-11-30)

Thread "Make x17 disk reads full NVMe speed". Measured on the x17 (Micron 2300 NVMe,
2 MiB MDTS) with `sweep nvme FILE` over the tether and hot-swapped probe builds of
sexdrive and sexfiles (probe patches: /mnt/project-files/disk-speed/).

## What it was
- Every file read ran ~60 MiB/s at any request size; Zebra loaded a 2 GB GGUF at 68 MB/s.
- Not the IPC path (Files round trip 5 µs), not interrupts (MSI-X wakes fine), not CPU
  power states (idle is HLT, profile made no difference).
- sexfs CPU: one full tree descent per 4 KiB block in `read_run` and again in the
  readahead walk (up to 1,024 per request), and every node fetch scanned all 1,024
  tree-cache slots linearly. Host: 64 KiB requests 102 MB/s with a RAM disk.
- Layout: the model was written by `zebra pull` in network-sized appends. Each append
  copied the partial last block to a new place (copy-on-write even when that block was
  written in the same, uncommitted transaction), and first-fit allocation then dropped
  blocks into the one-block holes earlier scattered copies left. On the x17 only ~1
  block in 3 sat next to the previous one, so each 64 KiB read became ~6 small serial
  NVMe commands and read 2x the bytes.

## What changed
- sexfs `find_slot`: hashed slot hint, verified before use (falls back to the scan).
- sexfs `walk_blocks`: block records read leaf by leaf (one descent per leaf).
- sexfs `read_run`: non-sequential reads with gaps (up to 8 unused blocks between two,
  under one unused block per kept block) take the span in one command
  (`Device::read_data_gather`; Files reads the span into its block buffer).
  Sequential readers with readahead-sized gaps keep the readahead path.
- sexfs writes: a partial block written to a new place in this transaction is
  rewritten in place (not in the last commit, so crash-safe); `alloc_data` starts a
  streaming file's next blocks at a 256-block free stretch instead of first fit.
- Files page cache: grown tiers 256/512/1024 blocks (floor 64), readahead window to
  128 blocks (was capped at 32 = 128 KiB).
- Tests: crates/sexfs/tests/read_runs.rs (commands per request, network-sized appends,
  gapped file, download into scattered free space; the last three fail on the old code).

## x17 numbers so far (fragmented file, before the write-side fix)
64 KiB sequential requests: 62 -> 89 MiB/s. The device time per command (~170 µs for
64 KiB, ~62 µs for 4 KiB) now dominates: next is bigger commands, several in flight,
and direct reads into the app's memory (per-core lanes stage 3).

Files already written scattered stay scattered until rewritten (copy the file, or
re-download it).

## Stage 1 of the I/O path redesign: 4 MiB reads kept in the DMA buffer
Andreas (2026-11-30): fix the shape of the I/O path and get well ahead of Linux.

SexDrive already runs a 4 MiB request as 32 NVMe commands in flight, DMA'd straight
into Files' block buffer, but file reads never asked for more than ~512 KiB: readahead
lived in the page cache (capped at half its capacity, 32-128 blocks on the x17), and
every request paid its own device round trip at queue depth 1-4.

- Files `fs_service::held`: a sequential reader's readahead (sexfs asks for up to
  LONG_RUN = 1024 blocks) is read in one 4 MiB device call and stays in the block buffer
  where the drive put it. The reader's next ~17 requests (sex_pdx::fs::IO_MAX each) are
  served from it with no device call and no page-cache inserts.
- The buffer's other users only ever overwrite its start (a read or write of N bytes
  lands at offset 0), so kept data past that stays good; a write over the kept sectors,
  any other command, or `diskfs_bridge_get_buf_va` (a holder may write anything) drops
  it. sexfs still checks every block's checksum after it is handed over.
- Two sequential readers taking turns would each replace the other's 4 MiB after one
  request: a long read that would replace kept data not half used goes through the
  page cache instead, as do the next 64 long reads.
- sexfs `Device::holds`: a request the device already keeps skips the readahead walk.
- Test: read_runs `a_device_that_keeps_readahead_gets_4_mib_commands` (32 MiB in
  240 KiB requests: 9 device commands, 8,220 blocks read for 8,192).

Next (stage 2): direct reads into the app's own memory. The app library gets the
file's extent map from Files once per window and SexDrive DMAs straight into the app's
buffer through the IOMMU (no Files copy, no client-region copy, requests of many MiB).
That needs one kernel addition: lending a client's pages to the disk driver's IOMMU
domain on Files' authority (syscall 90). Design: PER_CORE_IO_LANES_2026_11_19.md stage 3.
