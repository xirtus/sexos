# File maps and multi-GB memory for std programs (self-build path B, B1c)

Date: 2026-11-30. Branch `claude/project-thread-3813fb`, PR #959.

* `sex_std::mmap::Map`: a file's bytes as page-aligned memory (read once into the run's
  own pages), private or written back on flush and drop, or anonymous. No kernel change;
  a map costs the file's size in memory. True demand paging from Files is a later step
  and would not change this API.
* `crates/sex-memmap2` (package `memmap2` 0.9.900; see the dlopen ledger for why): the memmap2 API over it, so rustc,
  cargo and the wild linker take it with
  `[patch.crates-io] memmap2 = { path = ".../crates/sex-memmap2" }`.
  `Mmap`, `MmapMut`, `MmapOptions` (offset, len, map, map_copy, map_copy_read_only,
  map_mut, map_anon), `MmapRaw`, flush and flush_range; advise and lock succeed and do
  nothing. Not there: remap, map_exec (executable memory is `sex_app::code`).
* Memory: a program's heap window is 256 GiB of addresses (or four times free memory);
  pages are real when the heap grows. `stdhello bigmem 2` takes 2 GiB in 256 MiB pieces,
  writes every page, reads it back, frees it and takes it again.

Proof: `scripts/program_std_gate.py` (stdhello 30 checks, the bigmem run on a 3 GiB
machine). sex-libc's `mmap` for C was there already (chello).

First gate run: on a 3 GiB machine `stdhello bigmem 2` got 1.25 GiB and was then
refused: the system and the image held in memory leave less than 2 GiB free there.
The gate's machine is now 6 GiB. Heap pages are real memory, so a compiler's
multi-GB heap needs a machine with that much free.
