# CI: `!cancelled()` instead of `always()`

Every `if: always()` in `.github/workflows/` (evidence uploads, step summaries,
SMAP audit, the `build` aggregate job, long-soak segment gates) is now
`if: ${{ !cancelled() }}`. They still run after a failure, but a cancelled run
(superseded PR push, manual cancel) no longer keeps uploading evidence or starts
the `build` job, so its runner slot frees at once. GitHub's own guidance after
the Xaebia move, where the org runs few concurrent jobs.
