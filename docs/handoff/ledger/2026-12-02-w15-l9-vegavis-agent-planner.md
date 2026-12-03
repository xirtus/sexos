# W15-L9 Handoff Ledger — Vegavis Multi-Step Tool-Call DAG Planner & Context Budget Manager

- **Date:** 2026-12-02
- **Lane / Branch:** `next-wave/w15-l9-vegavis-agent-planner`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l9-kvm-scoreboard`
- **Scope:** Multi-step AI agent DAG execution planner (`tool_planner.rs`) and token-aware salience context budget manager (`context_budget.rs`) in `apps/vegavis`.

## Deliverables

1. **`apps/vegavis/src/tool_planner.rs`**
   - `ToolPlan`, `PlanStep`, `StepStatus::{Pending, Ready, Running, Done, Failed, RolledBack}`, `ToolEffect::{ReadOnly, Write, Network, Exec}`, `RetryPolicy`, and `CompensationAction`.
   - Deterministic Kahn topological validation rejecting duplicate IDs, self-dependencies, unknown dependencies, and cycles (`PlanError::CycleDetected`).
   - Parallel-eligible readiness scheduling (`ready_steps`, `ready_steps_authorized`) that promotes newly unblocked downstream steps only when all upstream dependencies reach `Done`.
   - **Collar** capability pre-flight validation (`preflight`, `start_step`) reusing `crate::skills::{CollarGrant, CollarRight}` and enforcing explicit user consent for `Write`, `Network`, and `Exec` tools.
   - Bounded exponential retry backoff (`RetryPolicy::backoff_for_attempt`) and reverse-completion-order compensating rollback (`FailureOutcome::FatalRolledBack`) on fatal failure or retry exhaustion.
2. **`apps/vegavis/src/context_budget.rs`**
   - `ContextBudgetManager`, `ContextBudgetConfig`, `ContextTurn`, `ContextRole`, and `CompactionReport`.
   - Deterministic `O(n)` UTF-8-safe fast token estimator (`estimate_tokens`, `estimate_turn_tokens`).
   - Pinned-system and pinned-skill instruction protection plus configurable recent-turns protection window.
   - Salience-scored multi-pass compaction preserving tool errors, user goals, and pinned skill instructions while summarizing and pruning stale low-salience turns first.
   - Unconditional hard budget invariant (`used_tokens() <= effective_max_tokens() <= max_tokens`) enforced across all pressure levels, including oversized pinned turns and zero-token limits.
3. **Module Wiring (`apps/vegavis/src/main.rs`)**
   - Mounted `pub(crate) mod context_budget;` and `pub(crate) mod tool_planner;`.

## Verification

| Check | Command | Result |
|---|---|---|
| Vegavis host unit tests | `cargo test -p vegavis` | **24/24 PASS** (9 new tests: 5 `tool_planner`, 4 `context_budget`) |
| Vegavis SexOS target check | `cargo check -p vegavis --target x86_64-sex-std.json -Z build-std=std,panic_abort -Z build-std-features=compiler-builtins-mem -Z json-target-spec` | **PASS** (0 warnings in new modules) |
| UI naming guardrails | `python3 scripts/tests/test_ui_naming_guardrails.py` | **6/6 PASS** |

## Guardrail Confirmation

- Exclusive write scope respected: only `apps/vegavis/src/{tool_planner.rs,context_budget.rs,main.rs}` and this ledger were touched.
- Main repo `/Users/xmacbookm5/Projects/Sex` and `servers/sexgpu-nv/` untouched.
- Canonical SexOS terminology followed (`graft`, `prune`, `hotswap`, `Reboot`); zero banned strings introduced.
