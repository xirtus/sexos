# 2026-11-29 Kaleidoscope agent control (Vegavis co-browsing)

Andreas asked for Muse-style co-browsing: Vegavis drives a real Kaleidoscope tab the
person watches, and hands it over for logins, CAPTCHAs and 2FA. Spec:
/mnt/project-files/vegavis/KALEIDOSCOPE_AGENT_CONTROL.md (sexos #918).

- New crate `crates/sex-cobrowse` (no_std + alloc, host tests): HTTP/1.1 requests and
  replies, MCP JSON-RPC over Streamable HTTP (protocol 2025-06-18; 2025-03-26 and
  2024-11-05 answered too), the ten browser tools and their schemas
  (readOnlyHint on snapshot, scroll, screenshot, tabs), page snapshots with numbered
  controls (password fields never carry a value), PNG screenshots (miniz_oxide).
- `apps/web/src/agent.rs`: off by default. Menu "Let Vegavis Use This Window", or
  `run +net kaleidoscope --agent`. Listens on 9223; refuses peers that aren't this
  machine (127/8, ::1 or its own addresses); token (RDRAND) kept in Kaleidoscope's own
  folder (`Kaleidoscope/agent.token`; programs can't read each other's folders), handed
  out by pairing: `POST /pair {"name":"Vegavis"}` shows "“Vegavis” wants to use
  Kaleidoscope [Allow] [Don't Allow]"; Allow answers `{"token","endpoint"}`. Sent as
  `Authorization: Bearer`; Origin must be
  local or absent. One agent tab (Tab.agent, stays with the slot): coral frame,
  "Vegavis is using this tab" in the bar, "Vegavis ·" on the tab. Replies are queued
  and sent as the connection takes them, never blocking the window. Not in private windows.
- Clicks are real pointer events at the element's box (scrolled into view); typing and
  picking go through a new prelude dispatch `agent\ttype|select` (setFocus,
  beforeinput/input/change, submit through the form). Password fields refuse typing.
- `browser_handoff` shows the question card ("Vegavis handed you this tab", Give Back),
  posts a Bell notice, and answers `returned` / `timed out` (10 min) / closed tab.
  Every other tool answers an error while the person has the tab.
- Gate: scripts/program_web_agent_gate.py (`--agent-selftest`: Kaleidoscope is its own
  loopback client through 20 steps; a forwarded connection from the host is refused).

Next: Vegavis's built-in "Kaleidoscope" tool server entry (Vegavis thread); scoped
grants via Collar/Keyholders later; iframes are shown as `[frame]` (not driven yet).
