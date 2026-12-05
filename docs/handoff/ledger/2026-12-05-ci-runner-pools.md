# CI runner pools: policy, measurements, build stage timings

- docs/ci/RUNNER_POOLS.md: the two pools (Xaebia 60, fork 20), merge-gate, overflow, x17 image and
  cancellation policy, and the 24-hour numbers.
- scripts/ci/pool_stats.py: queue/run time and pool use for the last N hours.
- scripts/ci/pick_pool.sh: names the pool with more free slots (for test/x17-* pushes and fork gates).
- scripts/sexos_build_trace.sh writes seconds per stage to target/build-stage-times.tsv;
  master_runtime_gate.sh prints the total and the 25 slowest stages as `[gate.build.time]`.
- satin.yml: a new push to a PR cancels its older run.
- Program ELFs are reproducible: fortune and jot built byte-identical from clean target dirs at two
  checkout paths. v332 vs v333 program hashes differed because sex-app changed between them.
