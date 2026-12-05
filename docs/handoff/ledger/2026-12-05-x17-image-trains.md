# 2026-12-05 x17 image trains (mega wave lane L01)

- scripts/x17/train.py builds test/x17-N from the proven x17 tree (tag x17-proven) plus every
  PR labelled x17-train, drops and names series that do not apply, records
  .x17-train.json, pushes, and skips when nothing changed.
- .github/workflows/x17-train.yml runs it every 2 h and dispatches x17-image.yml.
- scripts/x17/run_checks.py runs scripts/x17/checks/*.toml over the tether on the Mac
  (send/grep/keys/type/click/shot) and writes the result table.
- docs/ci/X17_TRAIN.md: proof classes P0-P4, how to queue a series, the OTA thread's steps.
- Host test: scripts/tests/test_x17_train.py.
