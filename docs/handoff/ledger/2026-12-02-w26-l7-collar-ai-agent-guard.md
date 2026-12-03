# Wave 26, Lane 7 — Collar AI-Agent Action Firewall & Prompt-Taint Guard

- **Branch**: `next-wave/w26-l7-collar-ai-agent-guard`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`
- **Write Scope**: `servers/collar/src/{ai_agent_guard.rs,lib.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w26-l7-collar-ai-agent-guard.md`

## Summary of Changes

1. **Collar AI-Agent Action Firewall & Taint Guard (`servers/collar/src/ai_agent_guard.rs`)**:
   - Implemented `#![no_std]` + `alloc` AI-agent firewall (`AiAgentGuard`, `TaintLevel::{TrustedUser, LocalWorkspace, UntrustedExternal}`, `AgentActionKind::{ReadLocal, WriteLocal, NetworkEgress, SystemPrune, SystemGraft, ClipboardRead, LaunchApp}`, `GuardDecision::{Allow, RequireConsentCard, DenyTaintExfiltration, DenyBudgetExhausted}`, `SessionBudget`, `HumanConsentOverride`, `AgentGuardPosture`).
   - Enforces strictly monotonic context taint escalation (`TrustedUser -> LocalWorkspace -> UntrustedExternal`). Once an agent session ingests untrusted external content (`UntrustedExternal`), silent `NetworkEgress` (data exfiltration) and destructive `SystemPrune` fail closed with `GuardDecision::DenyTaintExfiltration`, while other sensitive actions (`WriteLocal`, `SystemGraft`, `ClipboardRead`, `LaunchApp`) require an explicit human Collar Consent Card (`GuardDecision::RequireConsentCard`).
   - Explicit human consent overrides (`grant_human_consent`) are restricted to `SILK_SHELL_PD`, target-bound (no wildcards), TTL-bounded (capped at `MAX_AGENT_CONSENT_TTL_SECS`), atomically consumed on first use (one-shot), and revoked immediately on desktop screen lock (`on_session_lock`).
   - Enforces per-session total action, mutating-write, network-egress, and sliding-window burst budgets (`GuardDecision::DenyBudgetExhausted`).
   - Implemented 1-click reversible `ActionUndoJournal` (`UndoOperation::{RestoreBytes, RemoveCreated, MoveBack, RevertState}`, `UndoJournalEntry`, `evaluate_and_journal`, `rollback_last`, `rollback_session`, `rollback_session_with`) for deterministic reverse-order (LIFO) rollback with error-preserving halt semantics.

2. **Crate Export & Ring-3 Service Wiring (`servers/collar/src/lib.rs`, `servers/collar/src/main.rs`)**:
   - Exported `pub mod ai_agent_guard;` and re-exported its public API from `collar`.
   - Instantiated static BSS `AGENT_GUARD: AiAgentGuard` in `servers/collar/src/main.rs`, wired PDX opcodes `OP_COLLAR_AGENT_TAINT` (`0xC9`), `OP_COLLAR_AGENT_CHECK` (`0xCA`), `OP_COLLAR_AGENT_CONSENT` (`0xCB`), and `OP_COLLAR_AGENT_ROLLBACK` (`0xCC`), pruned exiting PD agent sessions in `OP_APP_EXIT`, and revoked active human consent overrides in `OP_COLLAR_SESSION_LOCK`.

3. **Unit Tests (`servers/collar/src/ai_agent_guard.rs`)**:
   - Added 5 comprehensive unit tests covering monotonic untrusted-taint exfiltration/prune denial, one-shot target/TTL/screen-lock-bound Silk Shell consent override, per-session total/category/sliding-window budget exhaustion, 1-click strict reverse-order (LIFO) undo journal rollback, and error-halting rollback + PD exit cleanup.

## Verification Results

- `cargo test --lib` (in `servers/collar/`): **PASS** (38 passed, 0 failed, 0 warnings — 5 new tests in `ai_agent_guard`)
- `cargo test --test formal_zero_trust` (in `servers/collar/`): **PASS** (7 passed, 0 failed, 0 warnings)
- `cargo check --target ../../x86_64-sex.json --features ring3 -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem` (in `servers/collar/`): **PASS** (0 warnings)
- `python3 scripts/tests/test_ui_naming_guardrails.py`: **PASS** (6/6 passed)
