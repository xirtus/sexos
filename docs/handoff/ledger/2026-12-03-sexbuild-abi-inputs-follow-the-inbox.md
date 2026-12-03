# 2026-12-03 sexbuild pins the ABI inputs the shell build pins

- Seen: the scheduled full CI on master failed in "Rust image builder parity and boot"
  since #951 (K1e part 1): `[FAIL] missing or unreadable ABI input
  kernel/src/ipc/messages.rs`. #951 replaced `ipc/messages.rs`, `ipc/reply_credit.rs`
  and `ipc/router.rs` with `ipc/mailbox.rs` and `ipc_v2/inbox.rs` and updated the list
  in `scripts/entrypoint_build.sh`, but not the copy in `tools/sexbuild/src/driver.rs`.
  The parity job is skipped on change-scoped runs, so the PR and the push run were green.
- `tools/sexbuild/src/driver.rs`: `ABI_INPUTS` names the same 94 files as the shell build.
- New host test `abi_inputs_are_the_shell_builds_and_exist` (runs in "Rust image builder
  host tests" on every change): the two lists are the same set and every entry is a file.
- Not this change, still red in the scheduled run: "Memory, lazy stacks and a heap twice
  the RAM" at 12 GiB (`heaptest did not finish`, failing in scheduled runs since at least
  2026-11-27) and, on 2026-12-02, "Pure-Rust linker (wild)" (`cp: cannot stat
  /tmp/sexos-wild-work/Cargo.lock` when Wild comes from the cache).
