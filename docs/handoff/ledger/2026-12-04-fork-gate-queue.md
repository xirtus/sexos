# Fork gate queue

While Xaebia/sexos's Actions pool is held at ~5 concurrent jobs, a green full
Rust CI run on the overflow fork xirtus/sexos-surculus is the merge gate
(Andreas 2026-12-04). `.github/workflows/fork-gate-queue.yml` runs only on the
fork (every 10 minutes and after each fork CI run) and calls
`scripts/ci/fork_gate_queue.sh`, which takes non-draft PRs with auto-merge on
(or label `fork-gate`), keeps their heads up to date with master, mirrors each
head to `gate/pr-N` on the fork, opens a fork PR `gate/pr-N` -> master (same
pull_request CI scope as Xaebia; fork master is kept equal to Xaebia master)
and squash-merges the
exact head sha once it is green there or on Xaebia's own `build` check.

Needs two secrets on the fork: `XAEBIA_TOKEN` (fine-grained PAT, Xaebia/sexos,
contents + pull requests read/write, owned by a repository admin so the
ruleset's pull-request bypass applies) and `FORK_TOKEN` (fine-grained PAT,
xirtus/sexos-surculus, contents + actions + workflows read/write).
Repo variables: `FORK_GATE_PARALLEL` (fork runs at once, default 2),
`FORK_GATE=off` pauses the queue. Remove when the hold lifts.

2026-12-05: two lanes. Xaebia's cap ramped up (59 jobs running), so PRs with
auto-merge merge natively on a green Xaebia `build`; the fork is the overflow
lane, skipping PRs whose Xaebia build is already running. Both lanes use the
ruleset's rule: green on the exact head, up to date with master not required.
