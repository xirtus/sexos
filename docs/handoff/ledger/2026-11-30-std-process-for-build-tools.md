# std::process for build tools (self-build path B, B1b)

Date: 2026-11-30. Branch `claude/project-thread-3813fb`, PR #959.

What a build tool does with child processes, in plain `std::process` on SexOS
(crates/sex-std, the Files server; no kernel change, no new system call).

## What programs get

* **Inherited streams.** A hidden child's `Stdio::inherit()` stdout and stderr come out
  of its parent's own (window, terminal or the parent's starter's pipe); it reads the
  parent's stdin when that is a terminal or a pipe. Before, a hidden child's output went
  to the serial record only.
* **Streams handed on.** `Stdio::from(File)`, an `std::io::pipe` end, and another child's
  `ChildStdout` (`a | b`) work. sex-std carries the bytes: one task per such child copies
  between Files' relay rings and the parent's descriptors (`process::pump`), and `wait`
  returns after the last byte.
* **`std::io::pipe`.** An in-process pipe (`sys_sexos_pipe`): 64 KiB, end of file when
  every writer closed, `EPIPE` when no reader is left; `poll`, `dup`, `fstat` know it.
* **Long argument lines.** A line over `fs::ARGS_MAX` (256 bytes), or one with an `@file`
  word, travels with the environment (`console_relay::ARGV_NAME`, `SEXOS_ARGV`), taken
  out before `main`. Grant words (`@/path`) stay in the PREPARE line, where Files checks
  them. Arguments and environment together: 64 KiB (`ENV_BYTES`, was 4 KiB; Files keeps
  the block on its heap per run now).
* **A shared folder.** `SEXOS_SHARE_FOLDER=1` in the child's environment
  (`CommandExt::share_folder`) starts the child in the parent's own folder
  (`console_relay::SHARE_FOLDER`, bit 6 of the pipe PREPARE's stdio word): its `/` is the
  parent's `/`, it holds the parent's `@` grants and no more, it is nobody's system
  program there, it starts in the parent's working folder, and it passes the variable on.
  cargo, rustc and the linker then name the same files the same way.
* **Program files from the build folder.** `Command::new("./target/debug/build/x/build-script-build")`
  (any program name with a `/`): Files prepares `./path` from the starter's own folder.
* **Room.** 16 relay slots per program (was 8). When slots or program rows are all in use
  by this run's children, `spawn` waits for one to end instead of failing; a child that
  ended gives its slot back even while its `Child` is kept.

## ABI

`sex_pdx::console_relay`: `SLOTS` 8 to 16, `ENV_BYTES` 4096 to 65536, new `ARGV_NAME`,
`SHARE_FOLDER`; `pipe_prepare` carries 7 bits. Files' PREPARE accepts `./path`.
sex-std exports `sys_process_spawn_io` and `sys_sexos_pipe`.

## Limits that remain

* Program rows: 17 in the whole system (kernel and Shell). A parallel build gets what
  is free and waits for the rest, so `cargo -j` above about 8 buys nothing yet.
* sex-libc's `posix_spawn` still uses the older call (no file actions).

## Proof

`scripts/process_gate.py` (apps/stdspawn, 34 checks): child to child pipe of 150 000
bytes, a file as stdout and stdin, `std::io::pipe` as a child's streams and between
threads, inherited streams in the parent's record, 121 arguments with an `@file` word,
70 000 bytes refused, a 28 KiB environment, stdhello writing into stdspawn's shared
folder (also from a working folder and as a grandchild), 24 children at once, and a
program file fetched into the program's folder and run from there.
