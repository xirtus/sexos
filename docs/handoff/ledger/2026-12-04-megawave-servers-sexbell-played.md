# Megawave port: sexbell credits taken frames when a period is refused

2026-12-04. One behaviour from Gemini's `sound.rs` change on
`backup/megawave/integrated` (wave 1-2 audio polish, `61a3c115f`/`3606be799`).

When the card refuses a period (`submit` returns `usb_gone`, `usb_full` or
`ring_full`), the frames Bell already took from each program's ring were never
counted in that ring's PLAYED counter, so the program's clock stayed behind
for good. Bell now credits them, the same way `forget_flying` does for
periods it drops.

Not taken from Gemini's version: keeping queued notes on a transient
`usb_full`/`ring_full` (left as master has it: notes are dropped). The rest of
the `sound.rs` change is held; see `2026-12-04-megawave-servers-sexbell.md`.

Tests: sexbell builds for `x86_64-sex.json`; Python tests that read sexbell
pass. There is no host harness for `sound.rs`.
