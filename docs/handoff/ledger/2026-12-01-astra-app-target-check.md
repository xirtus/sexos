# 2026-12-01: CI checks Astra app bins for the SexOS std target

The Rust CI `astra-app-targets` job runs for every full-scope PR and scheduled run. It
checks the `assuit`, `spreadeagle`, `pdf` (Vellum), `abacus`, and `calendar`
(Dreamroot) packages with `cargo check --locked --release` for
`x86_64-sex-std.json` and `-Z build-std=std,panic_abort`.

The aggregate `build` job needs this job, so an app bin that fails its SexOS-target
check makes the PR red even when host tests pass. The job skips document-only and
master push smoke runs under the existing CI scope rule.

Proof: `python3 -m unittest scripts.tests.test_workflow_build_scalars` parses the
workflow and validates every shell command, the scope condition, and the aggregate
job's dependency list. The first full-scope PR run proves compilation of all five
bins on the Linux CI runner.
