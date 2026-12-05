# sexgate serves xsh: files and Spindle's shell under the key's caps

xsh is X9's shell protocol (github.com/xirtus/x9, `docs/XSH.md`): one fixed suite at
CNSA 2.0 level (ML-KEM-1024 + X25519, Ed25519 + ML-DSA-87, AES-256-GCM), keys pinned
by fingerprint. Until now only the Linux `xshd` spoke it. sexgate now serves it on
its own TCP port (9022, `--xsh-port`) beside SSH.

- `crates/sexgate-core/src/xshd.rs`: `XshConnection`, without I/O, like `Connection`
  for SSH. Handshake, records, streams. Keys come from `xsh_authorized` in `--dir`:
  `xsh-sha384:<fingerprint> cap://sexfiles/<folder>?ops=rwcd [cap://sexshell] [note]`.
  The identity is `xsh_identity` (made on first run, same format as the `xsh` tools);
  its fingerprint is logged for `xsh -k`. With no key listed, xsh does not listen.
- Files (`x9files.rs`): a stream of kind X9 carries SXP requests (`Walk`, `Read`,
  `Stat`, `List`, `Create`, `Unlink`, `Rename`, `StageOpen`, `StageChunk`,
  `CommitPath`), so `xsh ls/get/put/mkdir/rm/mv` work. `sxp-ns` runs them against
  `CapFiles`, which checks every call against the key's `CapSet` (the SFTP rules)
  before `Files` sees it. The share is the X9 path `/share`. Uploads are staged in
  `/.x9-stage` and moved to their name in one step once whole and BLAKE3-checked.
  `Attach` and `CapGrant` close the stream: rights cannot be swapped or minted.
- Shell (`shell.rs`): with `cap://sexshell`, `xsh HOST` and `xsh HOST COMMAND` get
  Spindle's shell (`spindle-shell`), run inside sexgate with a `Host` that reaches
  only the key's folders. Programs cannot be started from it yet. Without that cap
  a key gets files only.
- New crates, all `no_std`, pinned: `xsh`, `sxp-ns`, `sxp-wire`, `sxp-cap` from
  xirtus/x9 at one commit (GPL-3.0-or-later), and through them `ml-dsa`,
  `ed25519-dalek`, `x25519-dalek`, `blake3`.
- xsh threads get an 8 MiB stack: ML-DSA-87 and ML-KEM-1024 work on large arrays.
- Tests: `cargo test -p sexgate-core` runs the server against the xsh client core
  in one process (who gets in, files held to caps, the shell held to caps, a
  terminal). `scripts/sexgate_gate.py` now also builds the real `xsh` client at the
  pinned commit and, against the booted guest, uploads, lists, downloads, runs
  `ls | get name`, checks a write outside the cap is refused and a stranger is
  turned away.

Not yet: xsh over UDP (roaming) on SexOS; grants (`Delegate`) are not honoured here,
only listed keys; no programs from the shell; uploads do not resume across
connections; per-session PKU domains; x17 proof.
