# Megawave port: sex-collar wire codes and target check

2026-12-04. From Gemini's `backup/megawave/integrated` branch (fork point
`236e25a3`), applied as a diff onto master.

What came over (wave 1, `61a3c115f`):
- `Right::ALL`, `Right::to_u8`/`from_u8` (stable non-zero wire codes 1..=10
  for PDX messages) and `Right::label` (text for a consent prompt).
- `DIARY_PATH` (`/system/collar/diary`), a public `Effect::as_str`, and
  `is_valid_target`, which the rules parser's token check now calls. It also
  refuses ASCII whitespace, but tokens come from `split_ascii_whitespace`, so
  parsing is unchanged.
- A test for the wire codes and target checks.
- Fuzz (wave 2, `664780137`): `fuzz_collar_rules` (rules parser, deny-over-permit
  and expiry invariants, diary line round trip) with its seeds and a `[[bin]]`
  entry; `fuzz/Cargo.toml` gains `sex-collar`.

Changed on the way: the label "power or Reboot machine" now reads "power or
reboot the machine".

Review fix (Codex): the fuzz target asserted a denial at every grant's
expiry, which is wrong when another matching permit is still active (a false
crash). It now asserts only when no unexpired matching permit remains; the
seed `overlapping_permits.rules` covers that case.

Left out:
- sex-crossdress `epoll_uring_shim` and `futex_signals`: Linux epoll, io_uring,
  futex and signal shims in the Windows-compatibility crate, with an
  "IPC v2 descriptor" that is not the kernel's IPC v2 (endpoints and
  notifications). Nothing on master runs Linux programs, so there is nothing
  for them to plug into; held as speculative.
- `fuzz_collar_enforcer_acpi`: it includes sources from servers/collar and
  servers/sexacpi that belong to the later servers slice.

Wording: no marketing claims in the ported code.

Tests: `cargo test --locked -p sex-collar`. sex-collar has no other consumer on
master, so no target build applies. The fuzz target was built with stable
cargo in `fuzz/` and ran from its seeds for 60 s without a crash.
