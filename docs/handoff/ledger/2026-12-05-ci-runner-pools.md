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
- Rust CI cost by job (pull requests, 24 h): Proof builds 24%, Native LLVM cross-build 9% (58 min per
  run, from source, no cache), Lossless encoder 8%, Host regressions 7%, wild linker 6%.
- scripts/ci_paths.sh + scripts/ci_paths.conf: heavy jobs with narrow inputs run on pull requests only
  when an input changed; master pushes, nightly and manual runs always run them. First user: the
  native LLVM cross-build (llvm-sexos), whose LLVM sources are pinned. `build` accepts it skipped when
  its inputs did not change.
- fork-gate-queue.yml: checkout without persisted credentials (the GITHUB_TOKEN header overrode FORK_TOKEN on push: 403), default 2 fork runs at once. First live tick with the tokens merged #1104 on its green Xaebia build.
