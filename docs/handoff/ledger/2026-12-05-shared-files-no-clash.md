# 2026-12-05 Shared files stop clashing (mega wave L02, part 1)

- Self-wait: `ACPI_AUX_COHORTS` and `PASSIVE_OBSERVER_SOURCES` moved out of
  `scripts/check_self_wait.py` into `scripts/self_wait_pins.py` as `('acpi', ...)`
  and `('observer', ...)` lines (union-merged). Passive observer files now accept
  any pinned digest per file, as timed sources already did. New tool
  `scripts/self_wait_pin.py add|check`; gate errors print the re-pin command.
- Kernel budget: `KERNEL_CODE_BUDGET` is the sum of `spec/kernel_budget/*.toml`
  (base 31,000 plus one `change` file per PR). Same number as before.
- `scripts/merge_master.sh`: merges master and regenerates `spec/abi_inputs.sha256`
  and `Cargo.lock` instead of hand-merging them.
- Guide: `docs/ci/SHARED_FILES.md`.
- Allocations: `spec/allocations/syscall/NNN.toml` (57 numbers incl. 5 retired)
  and `spec/allocations/config/NNNN.toml` (63 ids), one file per number;
  `scripts/tests/test_allocations.py` keeps them in step with the kernel dispatch
  and `sex_config::id`.
