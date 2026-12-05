# Image build: reuse the saved layout seed (2026-12-05)

Why: the x17/CI image build took 1675 s over 128 stages (run 47511440263); Splicy Studio
alone took 829 s. Programs whose code holds WRPKRU/XRSTOR bytes at the default layout are
linked again with SEX_LAYOUT_SEED=1, 2, ... Every build restarted that search at the
default layout, so with a warm target cache a program whose clean seed is S still relinked
S+1 times (Splicy Studio: fat LTO, codegen-units 1, minutes per link; services: a
--shuffle-sections RUSTFLAGS change rebuilds every crate under it).

Change:
- scripts/sexos_build_trace.sh (cargo_manifest) and scripts/build_splicy_studio.sh save
  the clean seed next to the binary (`<binary>.layout-seed`, rides the target cache).
  The next build tries that seed first; when the binary comes out byte for byte as it
  was and key_bytes passes, the search is skipped. Anything else searches from the
  default layout exactly as before, so the result never depends on the cache.
- scripts/master_runtime_gate.sh prints the build log's `[layout]` lines after
  `[gate.build.time]`, so relinks show in CI logs.
- Test: scripts/tests/test_layout_seed_reuse.py.

Not changed: tools/sexbuild (same outputs; its search still starts at 0).
Before/after numbers: compare `[gate.build.time]` on the first master run after merge
with run 47511440263.

## Result (2026-12-05 17:30 UTC)
No program needed a relink on master after the merge (no `[layout]` lines), so the
saving was nil: builds took 1402 s and 1731 s (Splicy Studio 611 s, 858 s) against
1675 s and 2987 s before, all within run-to-run spread. Splicy Studio rebuilt in full
even between commits that changed none of its crates (45339cab -> 95be641c), so the
next change logs cargo's fingerprint reasons (`[gate.build.why]`) to find out why.
