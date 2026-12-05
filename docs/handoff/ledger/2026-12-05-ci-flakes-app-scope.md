# CI flakes fixed at their cause, app-only PRs skip system jobs (2026-12-05)

Mega wave lane L03. Flake ledger: `docs/ci/FLAKES.md`; list flakes from both pools with
`python3 scripts/ci/flakes.py [HOURS]`.

- chello `select times out`: timed with `gettimeofday`, which steps when the network sets
  civil time. Now `CLOCK_MONOTONIC`, and a failure prints `sel`, stdin and `waited_ms`.
- Batik PSD export: `control()` read `[batik.control] ... y=192` while it was half written
  and clicked y=1. Control and canvas lines must now end in a newline.
- Kaleidoscope MediaRecorder: a pass more than a slice late puts several slices in one
  piece and now logs `[web.recorder.piece.late] id= slices= t=`; the recorder gate counts
  slices, not passes.
- Shields address-bar page: waits up to 60 s for the four `[web.shields.blocked]` lines
  instead of counting them when the page script runs.
- MV3 extension gate: checks `[web.suggest] typed=` before Enter and types once more if a
  key was lost (`[gate.extensions.retype]`). Where the key is lost is still open.
- Crossdress Linux L1: the assertion now carries the VM stop line and the last guest lines.
- Path scoping: `scripts/ci_paths.conf` gains +/- lines (first match per file decides; an
  unmatched file needs the job). On pull requests that change only apps the job does not
  launch (plus ledger files), these jobs skip: truth, profiles, denim-double,
  input-payload-proof, devices, latency, crossdress-linux, js-jit (about 230 of 820
  job-minutes, 15 jobs). Job `changes` outputs `skip` (",a,b,"), `build` accepts those
  skips. crash, leaks, wild-linker and editions still run. Nightly runs everything.
- `scripts/ci/pool_stats.py` prints jobs and job-minutes per PR gate run, and PR-gate
  job-minutes per merged PR.
- Baseline (24 h to 2026-12-05 20:30 UTC, Xaebia): 61 PR gate runs, 35 jobs and 717
  job-minutes each (median), wall 147 min median from push (queue included), 2,230 PR-gate
  job-minutes per merged PR (39 merges; re-runs and superseded runs included).
