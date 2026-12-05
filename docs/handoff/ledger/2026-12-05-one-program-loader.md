# One program loader (stage 4, slice 4b)

Date: 2026-12-05

The kernel filled a program image in three places, each with its own page-splitting write
loop, relocation loop and code scan: `app_resources::load_program` (programs),
`program_records::start_one` (program records) and `service_restart::replace_image`
(a replaced service). The three now call the same two helpers in `sex-pdx`:

- `program_image::fill(elf, image, base, put)` writes the file's bytes and then the
  relocations; `put(page, inside, bytes)` writes inside one window page and answers false
  when that page has no memory. `Image::pages()` and `Image::executable(page)` describe
  the layout.
- `program_code::scan_pages(pages, page)` checks code pages in address order for an
  instruction that rewrites protection keys; a page without code ends the run.

Each caller keeps what is really its own: where frames come from, what the page table
entries say, and what happens on refusal. Log lines are unchanged
(`[app.program.rejected] ... reason=key_instruction page=N offset=0x...`,
`[record.rejected]`, `[service.hotswap.err]`). Program records now scan pages in address
order like the other two, which is the same or stricter than scanning segment by segment.

Kernel 30,929 to 30,855 formatted code lines; budget 31,000 to 30,900. Whole-file pins for
`app_resources.rs` and `service_restart.rs` in `scripts/check_self_wait.py` re-pinned (no
wait was added or changed).

Proof: kernel type-check; new host tests `fill_writes_the_file_then_its_relocations` and
`scan_pages_joins_adjacent_code_and_stops_at_data`; `tests/server_hotswap.rs`; the
app resources, catalog, source pin, fault recovery and service peer host gates; the
Python suite; `scripts/check_architectural_truth.py`. The QEMU gates that load programs,
refuse a key instruction (`program_jit_gate.py`, `isolation_matrix_gate.py`) and swap a
service run in CI.
