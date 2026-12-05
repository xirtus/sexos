# sexgate stage 2: the daemon and SFTP held to caps (2026-12-05)

## What changed

- `crates/sexgate-core`: one `Connection` per client, without I/O. The SSH server
  from `sex-ssh` plus:
  - `caps.rs`: `cap://sexfiles/<path>?ops=rwcd[&exp=<unix>]` tokens from the key's
    `authorized_keys` line. `r` read/list, `w` write, `c` create, `d` delete/rename
    (X9's letters). Malformed tokens grant nothing; other services' tokens are kept
    but mean nothing here.
  - `sftp.rs`: SFTP v3 server (OPEN/READ/WRITE/CLOSE, OPENDIR/READDIR, STAT family,
    MKDIR/RMDIR/REMOVE, RENAME, `posix-rename@openssh.com`). Every request is checked
    against the caps first. Folders above a grant list only the way down.
  - `files.rs`: the `Files` trait and its std::fs version. No in-place writes: an
    upload goes to a hidden part file and is renamed over the target at CLOSE, so
    readers see the old file or the whole new one. Symlinks are never followed out.
  - Shells, commands and other subsystems over SSH are refused with a pointer to
    xsh; a key without file caps gets no SFTP.
- `apps/sexgate`: the program. `run +net sexgate [--port N] [--dir FOLDER]
  [--classic-kex]`; host key and `authorized_keys` in `/system/sexgate`; a thread
  per connection; RDRAND-based randomness, refusing to run without it.
- `sex-ssh`: `Ed25519` is `Clone`.
- Build stage `build_sexgate`; CI runs `cargo test -p sexgate-core`.

## Tests

`cargo test -p sexgate-core`: cap parsing/refusals, and the system OpenSSH `sftp`
client against the daemon core over TCP: mkdir, 3 MB put/get round trip, ls,
rename, rm; reads outside the grant and `../` refused; a read-only key cannot put
or rm; a key without caps gets no SFTP; `ssh host cmd` is refused with exit 1.

## Not yet

A QEMU gate that logs in to the running program; per-session protection domains
(today: one program, checks in code); partial in-place writes and resume
(`reput`); X9-backed staging with BLAKE3; xsh.
