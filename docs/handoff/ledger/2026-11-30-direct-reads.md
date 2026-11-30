# 2026-11-30: direct reads, the drive writes straight into the program

Andreas (2026-11-30): fix the shape of the I/O path and get well ahead of Linux; the
single address space should make big files faster, not slower.

Stage 2 of the disk read redesign (stage 1, 4 MiB kept reads, is in
2026-11-30-disk-read-speed.md). Linux's buffered read copies every byte from its page
cache into the program; O_DIRECT avoids that only for programs written for it. Here
every program's large `read` goes straight from the drive into its own memory.

## Path
1. sex-app `files::read_at` (so Rust `std`, the C library and every app): a read of
   1 MiB or more into a page-aligned buffer at a block-aligned offset sends
   `w::READ_DIRECT` with the buffer's address, up to `w::DIRECT_MAX` (32 MiB) per call.
   sex-std page-aligns heap blocks of 1 MiB and up, so `Vec`s used as read buffers
   qualify.
2. Files treats it as a READ in every check (grants, homes, volumes). Only a plain
   sexfs file on the system disk is answered directly: `sexfs::Fs::block_map` gives
   each block's place and checksum, `dma_lend::lend_client` lends the program's pages to
   SexDrive's IOMMU domain, one `BLOCK_READ_DEVICE` per run of side-by-side blocks (up
   to 4 MiB: 32 NVMe commands in flight), then the loan is returned. The data area
   answers `DIRECT_DONE`, the byte count and the block checksums.
3. The program checks each block (`sex_pdx::fs::block_sum`, the same function as
   `sexfs::checksum`). Anything else (refused, an ordinary READ's answer, a checksum
   that does not match) falls back to reading through the shared region.

## Kernel (syscall 90, about 90 lines; budget 24,700 -> 24,800)
- `OP_OFFER(va, bytes)`: any program offers part of its own heap for the next direct
  read (sex-app does so just before asking Files). One offer per program, replaced by
  the next, used up by a lend, dropped when the run ends.
- `OP_LEND_CLIENT(slot, client, va, bytes)`: the caller names a region it shares with a
  driver (Files' block buffer; its peer is SexDrive) and lends within the client's
  offer. (Not tied to IPC reply state, so it is the same before and after K1e.) The pages must be the client's own
  heap pages from `grow` (`app_resources::heap_frames`, the same check VM loans use).
  Device-write only.
- `OP_RETURN_CLIENT(slot, address)`: only the lender returns it.
- `iommu::revoke` (a service restarting) also ends the loans it made as a lender.
- `vmx::lent` also reports client-lent frames (Denim never takes them, code is never
  sealed over them); `vmx::revoke` (a program's run ends) calls `iommu::end_client`:
  its lent device addresses are pointed at one spare page, so a read still in flight
  lands there and not in a freed frame.

## ABI
- syscall 90 ops 3 `OP_LEND_CLIENT`, 4 `OP_RETURN_CLIENT`, 5 `OP_OFFER`.
- block protocol `BLOCK_READ_DEVICE` = 9 (Files to SexDrive only).
- file protocol `READ_DIRECT` = 52, `DIRECT_DONE`, `DIRECT_MAX`, `block_sum`.

## Tests
- crates/sexfs/tests/read_runs.rs: `block_map` against `Fs::read` on a download-shaped
  file; the checksum value pinned with crates/sex-pdx/tests/direct_read.rs.
- Not yet run on the x17 (needs an image with this branch). Expected: one 32 MiB call
  per Files round trip, ~8 x 4 MiB batches, no copies; the drive's ~3 GB/s is the limit.
