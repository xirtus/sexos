# 2026-12-01: Run the nightly 12 GiB Denim proof with KVM

The scheduled Rust CI run on 2026-11-29 at 17:48 UTC (run 46291663724)
passed the heap and 1 GiB double-memory gates. The 12 GiB gate started at
20:14 UTC under QEMU TCG and produced no result before the GitHub runner
shut down at 21:43 UTC. The 2026-11-27 and 2026-11-28 nightly runs ended
the same way. The runner stopped below both the gate's 300-minute limit and
the job's 355-minute limit, but the log does not identify why it stopped or
establish a kernel or Denim defect. A different job in the November 29 run
used KVM successfully on a hosted runner.

As a mitigation, the scheduled 12 GiB gate now requires `/dev/kvm` and runs with KVM and the
host CPU. If KVM is unavailable, the job fails promptly with an explicit
reason instead of spending hours in TCG. `denim_double_gate.py` also prints
the latest heap progress every minute, so a future interruption leaves
useful evidence in the job log. The cause of the runner shutdown remains open
until a subsequent scheduled run supplies more evidence.

Proof: `python3 -m py_compile scripts/denim_double_gate.py` and
`git diff --check` locally. The full 12 GiB result awaits the next scheduled
CI run; no manual workflow dispatch was used.
