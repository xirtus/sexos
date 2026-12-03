# 2026-12-03 The inbox's Kani proofs over every caller id run on a small inbox

- Seen: the nightly "Bounded proofs (Kani)" job has ended with exit 143 ("the runner has
  received a shutdown signal") in `one_call_one_answer_to_that_caller` since #951 landed
  (2026-12-01 and 2026-12-03). Pull requests only prove the quick harnesses, so #951 was
  green. Reproduced with Kani 0.68.0 under a 12 GiB limit: CBMC aborts after two minutes.
- Cause: with a caller id free in every bit, the caller's entry is written through an
  offset the solver keeps symbolic across the whole inbox (14 KiB with its 256 requests),
  for four lookups of up to 128 entries each. Fixing the entry's home slot (what the old
  reply-credit proof did) does not help: the offset stays symbolic.
- `fuzz/models/build.rs` writes `kani_inbox.rs`: `kernel/src/ipc_v2/inbox.rs` with room
  for 4 callers, 4 requests and 2 answers, nothing else changed, and the build fails if
  one of the three constants is no longer found. `inbox_small` in the Kani library.
- `one_call_one_answer_to_that_caller` proves the same property on it for every caller
  and every other id (10 s). New: `two_callers_stay_separate_and_a_refund_is_exact`
  (73 s), the proof the reply-credit table had and the inbox lost: two callers, whether
  or not their entries collide, are answered as often as they called, and a refund is
  owed again exactly once. `an_answer_needs_a_call` stays on the full-size inbox (44 s).
- Checked that the proof is not empty: with its last assertion turned around Kani
  reports the failed check.
- Pull requests now prove `one_call_one_answer_to_that_caller` too.
