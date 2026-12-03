# Desktop latency gate: compare p95 over idle, 80 keys

The 4-core busy step of `scripts/latency_gate.py` failed unrelated PRs (#954 and Codex runs):
it asserted the loaded p99 within 20 ms of the idle p99, but with 40 keys p99 is the single
slowest key, and master's own runs show one key at 100-130 ms now and then on the shared host.

- The over-idle check now compares p95 (loaded minus idle), still at 20 ms.
- CI times 80 keys per phase instead of 40, so p95 sits a few keys in from the slowest.
- The absolute loaded p99 cap (200 ms on KVM) is unchanged and still catches a real stall.
