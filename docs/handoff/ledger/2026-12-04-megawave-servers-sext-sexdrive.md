# Megawave port: servers/sext and servers/sexdrive (not ported)

2026-12-04. Gemini's `backup/megawave/integrated` changes to these two
servers were reviewed and left out.

servers/sext (wave 1, `61a3c115f`):
- `main.rs`: the fault branch would decode a fault notice only when
  `policy::classify_fault_opcode` says `0x103`. `FaultNotice::decode` in
  sex-pdx already refuses any other opcode, so the change does nothing.
- `policy.rs`: a demand-zero / lazy-stack region evaluator and a fault-storm
  guard that nothing calls (`#[allow(dead_code)]`), duplicating checks
  `pager.rs` already makes. It also names `0xF0` as a "legacy V1" fault
  opcode, which is `OP_SILKBAR_PING` today. No live effect, so not ported.

servers/sexdrive (wave 40, `3c0fe3d68`): `nvme_pipeline.rs` and
`hotswap_state.rs` are not reached by any `mod` line on Gemini's branch, and
`servers/sexdrive` itself is not a workspace member and has no build stage
(the NVMe driver that boots is `apps/sexdrive`). The files compile and their
11 host tests pass on their own, but they model queue/TRIM/SMART state for a
hotswap that no driver feeds. If wanted, they could land in `apps/sexdrive`
as a standalone module after #968 (which holds `apps/sexdrive/src/main.rs`).
