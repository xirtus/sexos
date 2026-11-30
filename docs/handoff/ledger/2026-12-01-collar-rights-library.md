# 2026-12-01: Collar rights library

## What changed
- Added the dual-licensed `sex-collar` library with the ten named rights and an exact
  `Grant` for one right, one target, one run and an absolute expiry.
- Defined `/system/collar/rules` as a strict, line-oriented `permit`/`deny` file.
  Each rule names its right, ASCII target, run and expiry. Parsing rejects the whole
  file on malformed or non-ASCII input; a matching denial overrides permission
  regardless of order.
- Defined a versioned, tab-separated diary record with hex-encoded UTF-8 text fields,
  preventing text in a target or actor from creating a forged line.
- This is host-tested policy data only. A future Collar service will authenticate
  callers, approve grants, mint capabilities and persist diary records.

## Proof
- `cargo test -p sex-collar`: four host tests pass, covering exact matching, run and
  expiry isolation, denial precedence, malformed rules and diary round-trip.
- `cargo check --locked --release -p sex-collar --target x86_64-sex-std.json
  -Z build-std=std,panic_abort`: passes locally.
- No kernel, server or ABI inputs changed.
