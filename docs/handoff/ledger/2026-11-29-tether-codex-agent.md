# 2026-11-29: Codex (ChatGPT) as a Tether agent, per-agent caller names

Ask (Andreas): give ChatGPT/Codex the same Tether access as Claude and Gemini.

- tether-bridge: `--agent codex` / ACP `tether/agent {"agent":"codex"}` runs the Codex CLI
  behind ACP, one `codex exec --json` per prompt, resuming the first run's thread
  (`thread.started`). Events map to ACP: `item.completed` agent_message -> message chunk,
  `item.started` mcp_tool_call -> tool-call update, `turn.completed` -> end_turn; a run
  that dies early still ends the turn, with its last stderr line in the chat.
  Codex runs `-s read-only` with the bridge's own MCP server; `--codex-cmd` sets the command.
- `--caller NAME` on `mcp` and `call`: requests carry the agent's name (claude, codex...)
  instead of "mcp"/"cli"; Claude mode passes `--caller claude`. Names are filtered to
  `[A-Za-z0-9_-]`, 24 chars.
- Tether app: Codex in the agent list (pill and `/agent codex`, aliases chatgpt/openai;
  gemini -> antigravity).
- Doc: docs/handoff/TETHER_CODEX.md (MCP config for Codex, CLI, in-app mode, rules).
- Unchanged: PIN pairing, the app's tier and kill switch, SexOS refusing remote disk and
  boot writes.
- Test: bridge::codex_tests (stand-in codex script). Not yet run against a live x17.
