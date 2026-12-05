# Kernel code budget, one file per change

`scripts/tests/test_kernel_design_guardrails.py` adds these files up:
`KERNEL_CODE_BUDGET = budget (base file) + every change`. A PR that moves the
budget adds ONE new file here instead of editing a shared number or table row,
so two kernel PRs in flight never conflict on the budget.

    # spec/kernel_budget/2026-12-06-device-move-3c.toml
    change = -400          # negative lowers, positive raises
    reason = "Lowered. Device move, slice 3c: ... left the kernel for ..."

A raise says why the code cannot be a server (docs/DESIGN_GUARDRAILS.md,
section 1). Only the kernel thread lowers the budget as shrink stages land.
The table in DESIGN_GUARDRAILS.md is the history up to 2026-12-05.
