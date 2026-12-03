# Wave 10, Lane 5 — OS-Wide Markdown AI Skills & Mix-and-Match Model Router

- **Date:** 2026-12-02
- **Branch:** `next-wave/w10-l5-os-ai-skills`
- **Scope:** `apps/vegavis/`, `crates/spindle-shell/`, `docs/handoff/ledger/2026-12-02-w10-l5-os-ai-skills.md`

## Delivered

1. **Vegavis Markdown Skills & Multi-Model Router (`apps/vegavis/src/skills.rs`, wired in `main.rs` & `app.rs`)**
   - Portable `.md` skill parser supporting YAML-like frontmatter (`name`, `trigger`, `model: local|claude|gemini|openai|auto`, `rights: files,network,...`, `description`) and ordered prompt/tool steps with `[tool:name]` / `` `tool:name` `` hints.
   - Built-in OS-wide starter skills: `/explain-error`, `/clean-downloads`, `/daily-brief`, and `/review-diff`, plus `SkillRegistry::load_dir` for user/project `skills/*.md` and `skills/<name>/SKILL.md`.
   - `ModelRouter` selecting local `Zebra` vs remote providers (`Claude`, `Gemini`, `OpenAi`) with explicit **Collar** capability-rights gating (`CollarRight`, `CollarGrant`, `RouteDecision::LocalZebra | RemoteProvider | Denied`) and optional local Zebra fallback when `network` is not granted.
   - Wired into `App` (`skill_registry`, `collar_grant`, `model_router()`, `skill_autocomplete()`, and `/skill` invocation + routing in `App::send()`).

2. **Spindle `#![no_std]` + `alloc` `/skill` Invoker (`crates/spindle-shell/src/ai_skills.rs`, mounted in `lib.rs` & `engine.rs`)**
   - Lightweight `no_std` + `alloc` Markdown skill parser, `SkillRegistry` (preloaded with the same 4 OS-wide starter triggers), and `/skill-name [args]` / `/skill <name> [args]` invoker that rejects multi-segment paths like `/bin/ls`.
   - Variable interpolator for `{{args}}`, `{{cwd}}`, and `{{last_output}}` across both prompt body and ordered steps.
   - Mounted as `pub mod ai_skills` in `lib.rs` and wired into `Engine::ai_skills()`, `Engine::ai_skills_mut()`, and `Engine::invoke_skill()`.

## Verification

- `cargo check -p spindle-shell` (`no_std`): **PASS** (0 warnings)
- `cargo test -p spindle-shell`: **PASS** (all integration suites + 4 new `ai_skills` unit tests)
- `cargo test -p vegavis`: **PASS** (15 passed, including 4 new `skills` unit tests, 0 warnings)
- Guardrails check: exclusive write scope respected; zero forbidden words (`graft`/`prune`/`hotswap`/`Reboot` followed).
