# Program rules out of the kernel (stage 4, slice 4a)

Date: 2026-12-05

`kernel/src/app_resource_state.rs` and `kernel/src/app_catalog_state.rs` were already pure
functions over plain data (no kernel types, only `sex_pdx` constants). They are now the
crate `crates/sex-program-rules` (its own crate, not `sex-pdx`, because they use `alloc`
and `sex-pdx` is linked by services without an allocator). The kernel re-exports them as
`crate::app_resource_state` and `crate::app_catalog_state`, so no caller changed.

- `ImageSource::boot_private` went from `pub(crate)` to `pub`; it is still `unsafe` and
  only BOOT calls it.
- Gates, tests and `spec/pdx.sexspec` read the files at their new path.

Kernel 31,455 to 30,929 formatted code lines; budget 31,550 to 31,000. No behaviour
change, so no x17 boot is needed beyond the next image built from master.

Proof: kernel type-check, `scripts/{app_catalog_host,app_activation_host,app_resources_host,program_source_pin_host}_gate.sh`,
the Python suite, `scripts/check_architectural_truth.py`.
