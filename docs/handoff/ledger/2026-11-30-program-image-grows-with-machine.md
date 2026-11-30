# 2026-11-30: A program may be as large as the machine allows (64 MiB cap lifted)

Asked through the self-build work (Andreas: remove the bottleneck): native rustc is 65.1 MB,
rustc with LLVM and clang are several hundred. Every program file passes through one region
BOOT gives Files (`IMAGE_SLOT_FILES`), which was a fixed 64 MiB.

- ABI change (named): `sex_pdx::program_store::IMAGE_BYTES` (64 MiB) is now the least the
  region can be; `IMAGE_BYTES_MAX` is 1 GiB; `image_bytes(free)` gives the size BOOT uses:
  a sixteenth of the memory free at BOOT, rounded down to a power of two (the frame
  allocator hands out powers of two). 2 GiB and under keep 64 MiB, 4 GiB gets 128 MiB,
  16 GiB 512 MiB, 32 GiB and up 1 GiB. ABI pins regenerated (`program_store.rs`,
  `boot_memory.rs`).
- Kernel (+3 lines, 24,673 of 24,700): `init_program_image` sizes the region and its copy
  window with `image_bytes`, halves it when no free block that large is left (never under
  64 MiB), and `program_image` checks a load against that length.
- Files: reads the region's own length (`memory_region_info`) instead of the constant, for
  `/bin` and path files, tickets, media and the disk store. The restricted helper path
  accepts any region from 64 MiB to 1 GiB. Removable media lists programs up to 1 GiB.
- The refusal now reads "That program is too large for this machine's memory."
- Not changed: the old disk program store between LBA 2048 and the file system still holds
  about 63 MiB in all (an on-disk layout). Large programs are files: `/bin/NAME` or a path.
- Cost: the region is reserved and zeroed at BOOT, so a 32 GiB machine gives up 1 GiB.
  Follow-up for the kernel pass: stage a load in frames taken on demand, so nothing is
  reserved and the limit becomes free memory.

Tests: `cargo test -p sex-pdx --test program_image` (sizes). New gate
`scripts/program_large_gate.py` in the Programs job: a 4 GiB machine fetches a 72 MiB program
into `/bin` and runs it; the same disk with 512 MiB refuses it with code 2. Kernel and Files
type-check; the guardrail, restricted-helper and image-loader host tests pass. x17 receipt:
pending.
