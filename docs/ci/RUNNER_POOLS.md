# CI runner pools

SexOS CI has two pools of GitHub-hosted runners:

| Pool | Repository | Concurrent jobs | Used for |
| --- | --- | --- | --- |
| Main | Xaebia/sexos (GitHub Team) | 60 | every PR's `build` gate (the merge gate), master pushes, nightly, x17 images by default |
| Overflow | xirtus/sexos-surculus (public fork) | 20 | PR gates and x17 images when the main pool is full |

## Policy

1. **Merge gate.** A PR merges on a green `build` for its exact head, from either pool. Being up to date
   with master is not required (the ruleset does not ask for it; the nightly full run catches two green
   PRs that break each other). With auto-merge on, a green Xaebia `build` merges by itself.
2. **Overflow.** When the main pool is full, start the PR's gate on the fork:
   `bash /mnt/project-files/ci/fork_gate.sh start <PR>`, then `fork_gate.sh merge <PR>` when green.
   With the fork's `XAEBIA_TOKEN` and `FORK_TOKEN` secrets set, `.github/workflows/fork-gate-queue.yml`
   does this automatically (two fork runs at a time; it skips PRs whose Xaebia `build` is running).
3. **x17 test images.** The OTA thread is the only one that builds them. It pushes `test/x17-N` to the
   pool `scripts/ci/pick_pool.sh` names (the one with more free slots); `x17-image.yml` builds there and
   uploads `sexos-image`. Never cancel the OTA thread's current x17 image run.
4. **Superseded runs.** Every PR workflow cancels its older in-progress run when the PR gets a new push
   (`concurrency` with `cancel-in-progress` on pull_request events). Master and nightly runs are never
   cancelled by PR pushes. Do not re-run a superseded or cancelled run.
5. **Measure.** `python3 scripts/ci/pool_stats.py [HOURS]` prints queue time, run time and how full each
   pool was. The image build prints its slowest stages as `[gate.build.time]` lines in the job log.

## Numbers (24 h to 2026-12-05 09:00 UTC)

- Xaebia: 630 runs, 3,357 jobs, 875 job-hours, of which Rust CI is 845 (about 11 job-hours per full PR
  run, longest job about 62 min). Job queue time median 20 min, p90 125 min, worst 283 min, during the
  new-org ramp (2026-12-04 15:00 to 21:00 UTC). Running jobs averaged 54 to 58 once the ramp lifted
  (00:00 to 09:00 UTC), so the main pool is full.
- Fork: 127 runs, 346 job-hours, queue median 0 min, but mostly idle after 21:00 UTC (0 to 12 jobs
  average). Automatic overflow needs the two token secrets.
- x17 test image: 21 min wall (median), of which about 18 min is the image build.

## Heavy jobs scoped by path

`scripts/ci_paths.conf` lists the inputs of heavy jobs; on pull requests they run only when an input
changed (`scripts/ci_paths.sh`), and the nightly full run runs them always. Now: the native LLVM tools
cross-build (about 1 hour, 9% of PR CI). Add a job only when its inputs are narrow and listed
completely, and say in the conf what a miss would let through until the nightly run.

## Image build time

`[gate.build.time]` in the image job lists the slowest build stages, followed by the
`[layout]` relink lines. A program's clean layout seed is saved next to its binary in the
target cache and reused when the binary comes out unchanged (ledger
2026-12-05-layout-seed-reuse.md). Baseline: 1675 s over 128 stages, Splicy Studio 829 s.

## App-only pull requests

System jobs (kernel models, proof builds, memory, drivers and disks, latency, Crossdress,
JS JIT) carry +/- lines in `scripts/ci_paths.conf`: a pull request whose changes are all
under apps those jobs do not launch (and ledger fragments) skips them; `build` accepts the
skip. Flakes: `docs/ci/FLAKES.md`, found with `python3 scripts/ci/flakes.py`.
