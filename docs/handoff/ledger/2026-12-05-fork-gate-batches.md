# Fork gate queue: one pool per PR, batched overflow (2026-12-05)

Why: at 21:00 UTC 388 jobs were queued (Xaebia 264, fork 124) and ten PR heads were
running in BOTH pools at once (fork gates started while their Xaebia run waited), so
about half the fork's capacity re-ran work Xaebia was also doing. Every wave-1 merge was
hours out. Duplicates were cancelled by hand (never a run that had runners, except
#1130's fork run, which was restarted).

Change (scripts/ci/fork_gate_queue.sh, fork-gate-queue.yml, fork_gate.sh project tool):
- A PR whose Xaebia run has started real jobs stays on Xaebia. Others are moved to the
  fork and their waiting Xaebia runs cancelled; runs with runners are never cancelled.
- Up to FORK_GATE_BATCH (default 4) movable PRs are merged together onto master with the
  fork's merge API (PRs that conflict are left out) and gated by ONE fork CI run on
  gate/batch-N1-N2-...; green merges every member at the sha the batch held, red tells
  each member and runs it alone next.
- XAEBIA_TOKEN needs Actions read/write on Xaebia/sexos for the cancels.
