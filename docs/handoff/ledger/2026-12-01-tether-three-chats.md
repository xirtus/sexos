# Tether: three concurrent agent chats, 2026-12-01

Ask (Andreas): keep separate conversations with Antigravity (Gemini), Claude, and Codex in the SexOS Tether app at the same time.

- The existing paired Tether connection carries three ACP chat lanes. Each lane owns its backend process, ACP session, transcript, pending prompt, and permission request. Switching the visible chat does not end another agent's session or lose its answer.
- Antigravity keeps the legacy ACP stream 0. Claude and Codex use dedicated ACP stream IDs outside the control, log, and ephemeral RPC ranges. The host bridge routes every request and response by lane, including permissions and cancellation.
- The Mac's `serve` listener remains on port 7178 and its MCP/CLI control listener remains on 127.0.0.1:7179. Claude, Gemini, and Codex can attach as separate MCP clients with their own `--caller` names; mutating RPCs still share the bridge's single lease and obey SexOS capability and kill-switch checks.
- No kernel or server change. The live x17 bridge is not restarted by this change.

Proof: host protocol and bridge tests, plus the SexOS-target `cargo check` for `tether`. Live x17 chat switching and simultaneous replies remain to be proven before merge.
