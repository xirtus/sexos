# sexgate stage 1: the SSH server core, post-quantum by default (2026-12-05)

First stage of sexgate, SexOS's remote access daemon (SSH-2/SFTP for outside
clients on TCP 22, native sexsh/X9 for SexOS-to-SexOS later). This stage is the
protocol core only: no daemon, no sockets, no files.

## What changed

- `crates/sex-ssh/src/server.rs`: an SSH server without I/O (`Server::receive`,
  `output`, `event`, `send`, `exit`). Key exchange `mlkem768x25519-sha256` only;
  classic `curve25519-sha256` just when `Config::allow_classic_kex` is set. Strict
  KEX always on. Host key and user keys `ssh-ed25519`; no passwords. AES-256-GCM only.
  Session channels (PTY, shell, exec, subsystem, window-change, signal), flow
  control both ways, client-started re-keying. Agent forwarding, X11 and every
  forwarding channel are refused.
- `crates/sex-ssh/src/hybrid.rs`: the ML-KEM-768 + X25519 hybrid (RustCrypto
  `ml-kem` 0.3.4, Apache-2.0 OR MIT) and classic X25519, shared by client and
  server. K is SHA-256(K_mlkem || K_x25519), encoded as a string.
- `crates/sex-ssh/src/authorized.rs`: OpenSSH `authorized_keys` plus the SexOS
  option `caps="cap://... cap://..."`. A session gets only its key's caps; a key
  without caps gets none. `command=`, `no-pty`, `restrict` understood; unknown
  options make the line unusable, as in OpenSSH.
- The `ssh` client now prefers `mlkem768x25519-sha256` too, and its EOF waits for
  input still held by the server's window (it used to cut long stdin short).

## Tests

`cargo test -p sex-ssh`: hybrid agreement and bad-key refusal, authorized_keys
parsing, our client against our server (PQ exchange, command, 5 MiB stdin echo
through both windows, unknown key refused, classic-only client refused unless
allowed, random junk), and the system OpenSSH `ssh` client against the server
(command, 300 KB stdin through `cat`, `-A` refused). The runner's OpenSSH 9.6
has no ML-KEM, so that test uses classic X25519; ML-KEM against OpenSSH 9.9+ is
still to be proven (Mac).

## Not yet

sntrup761x25519 (the only Rust crate pulls in an OS random source), the daemon
(`servers/sexgate`), per-session PKU domains, SFTP onto Files/X9, sexsh.
