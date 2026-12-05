# Folder and file handles in Files: a held object, not a remembered path

Asked by Andreas on 2026-12-04 (item 3 of the C++ programs work): `openat` and its family
in sex-libc (#1072) faked folder descriptors by remembering the path a folder was opened
by. He chose the real design over the easy one. Files now gives out handles, the way
Fuchsia and WASI do.

## What a handle is

- A handle names the object itself. On the SexOS filesystem (the system disk's and the
  encrypted home's) it is the object's id, which sexfs never reuses. A rename of the
  object, or of any folder above it, changes nothing for whoever holds it.
- A path used with a handle is walked down from that object one plain name at a time.
  There are no links and `..` is refused, so the path reaches the object or its contents
  and nothing else. There is nothing to race: no path is looked up twice.
- The only way in is a first OPEN from the run's own names (handle `NAMESPACE`), checked
  by `confine` exactly as every path request is. So what a run can reach is unchanged;
  what changed is that it can now hold it.
- A handle carries rights (READ, WRITE, MODIFY). A handle opened through another asks for
  no more than that one has, or is refused. This is the piece the rights model (Collar,
  Keyholders) needs: a grant can become a handle with exactly the rights granted.
- Handles are a run's own. They end with the run, with the volume they are on (eject, home
  lock), and with Files' own run (`BAD_HANDLE`).
- Other systems' volumes under `/media` (FAT, exFAT, ext4, NTFS) are reached by path in
  `sex-volumes`, so a handle there is the path it was opened by on that mount. It ends
  when the volume is ejected. Giving those back ends ids is a later step.

## ABI change: Files protocol, handle requests (`crates/sex-pdx/src/fs.rs`)

- New kinds `OPEN` (54) and `CLOSE` (55; 52 is master's READ_DIRECT), and the flag `AT` (0x80) on STAT, LIST, MKDIR,
  CREATE, REMOVE, RENAME, READ, WRITE and TRUNCATE. With them the path area starts with a
  handle (u32 LE), then a relative path; RENAME carries both handles, then the two paths.
- OPEN's `offset` holds flags (`CREATE`, `EXCL`, `TRUNC`, `DIR`, `FILE`) and the rights
  asked for. It answers the handle and the object's STAT in one round trip. `CREATE | EXCL`
  makes the entry or answers EXISTS inside one request (before: a STAT, then a CREATE).
- REMOVE with `AT` may say file-only or folder-only, checked as it removes.
- New statuses `BAD_HANDLE` (63) and `TOO_MANY` (64). A run holds at most 1,023 handles.
- Every path request works as before. Programs built before this keep working.
- sex-std's library calls gain `sys_openat`, `sys_mkdirat`, `sys_unlinkat`, `sys_fstatat`
  and `sys_renameat` (SexOS additions, used by sex-libc).
- No kernel change, no syscall, no on-disk format change.

## What changed

- `crates/sexfs`: `open_in`, `create_in`, `mkdir_in`, `unlink_in`, `rename_in`, `entry_in`
  start at a directory id. The path calls are the same calls from the root.
- `servers/sexfiles`: `handle_table.rs` (numbers with generations, per client),
  `handles.rs` (resolution, rights, and the same rules a path request observes: commit
  order, clients' stat caches, home's sealed file, mounted images, the organizer).
  `fs_service::run_from` and `home::run_from` run a request from a held object.
- `crates/sex-app`: `files::direct::handle::Handle`.
- `crates/sex-std`: every open file and folder is a handle. An open file keeps working
  when it is renamed (before, the next read failed); reads and writes skip the path walk
  they used to cost on every request. New `sex_std::fs::Dir`, a held folder for Rust
  programs: hand one to a part of a program and that part has this folder and nothing else.
- `crates/sex-libc`: `openat`, `mkdirat`, `unlinkat`, `fstatat` and new `renameat` go
  through real folder descriptors; the path memory from #1072 is gone.

## Not in this change

- A file removed while open is gone at once (reads answer "not found"); POSIX keeps it
  until the last close. That needs sexfs to keep an unnamed object alive and collect it
  after a crash.
- The working folder is still a path. It can become a handle (`fchdir`) later.
- Grants (`@/path`) are still words on the argument line checked by `confine`. Next step
  for the rights work: Files hands a run its grants as handles with the rights granted.
- A program built with this sex-std needs this Files; both ship in one image.

## Proof

- Host: `scripts/sexfs_host_gate.sh` runs `crates/sexfs/tests/by_object.rs` (follows a
  rename, never leaves the folder, a removed folder is dead, ids are not reused),
  `handle_table.rs` (a closed number names nothing, numbers from before a restart name
  nothing, revoke) and `crates/sex-pdx/tests/fs_handles.rs` (request form).
- QEMU (`scripts/program_std_gate.py`): `stdhello` 28 checks (was 22), `chello` 40 (was 32)
  and 43 with the network (was 35), `cxxhello` 32 on the real handles.
- x17: owed before merge (the file service is x17-facing).
