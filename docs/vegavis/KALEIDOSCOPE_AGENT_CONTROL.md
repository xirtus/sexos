# Kaleidoscope agent control (shared browsing with Vegavis)

Status: proposal from the Vegavis thread, 2026-11-29. Andreas asked for Muse-style
co-browsing: Vegavis drives a real Kaleidoscope window that the person can watch, and
hands the window to the person for logins, CAPTCHAs and 2FA, then takes it back.

## Shape

Kaleidoscope serves a **Model Context Protocol server** (Streamable HTTP, protocol
2025-06-18) on `http://127.0.0.1:9223/mcp`, only while the person has turned on
"Let Vegavis use this window" (a toggle in Kaleidoscope's menu, or `run +net
kaleidoscope --agent`). Vegavis already has an MCP client (vegavis-core `mcp`), so it
needs no new transport, and any other MCP client can use the browser too.

- Loopback only; refuses other addresses. One agent tab at a time, marked with a
  coloured frame and "Vegavis is using this tab" in the address bar.
- Every request needs a token from pairing (programs can't read each other's folders):
  `POST /pair {"name":"Vegavis"}` shows the person a "Vegavis wants to use
  Kaleidoscope [Allow] [Don't Allow]" card. Allow answers 200
  `{"token":"<64 hex>","endpoint":"http://127.0.0.1:9223/mcp"}`, Don't Allow 403, a
  pairing already open 409. Vegavis keeps the token in its own settings and sends it as
  `Authorization: Bearer`; it lasts across Kaleidoscope runs, and a 401 means pair again.
- Passwords, cookies and the autofill vault never cross this interface. Fields of
  type password are reported as `[password field]` with no value.

## Tools

| tool | readOnlyHint | arguments | answer |
|---|---|---|---|
| `browser_open` | false | `url` | title, final URL |
| `browser_snapshot` | true | `max_chars?` | page text in reading order with numbered interactive elements: `[12 link "Sign in"]`, `[13 input "Email" value=""]`, `[14 button "Next"]` |
| `browser_click` | false | `element` (number from the snapshot) | new snapshot summary |
| `browser_type` | false | `element`, `text`, `submit?` | ok |
| `browser_select` | false | `element`, `option` | ok |
| `browser_scroll` | true | `direction` (up/down), `pages?` | ok |
| `browser_back` | false | | title, URL |
| `browser_screenshot` | true | | PNG (MCP image content), for models that see |
| `browser_handoff` | false | `reason` (shown to the person) | blocks until the person presses **Give Back to Vegavis** (or 10 minutes), then answers `returned` or `timed out`; Vegavis never sees what was typed meanwhile |
| `browser_tabs` | true | | the agent tab's URL and title |

Element numbers stay valid until the page changes; a stale number answers an error
that says to take a new snapshot.

## Handoff in the window

While a handoff is open the page is fully the person's (keys, pointer, autofill),
Kaleidoscope shows a bar "Vegavis handed you this tab: REASON  [Give Back to Vegavis]"
and posts a Bell notification. Vegavis's chat shows "Waiting for you in Kaleidoscope".

## Vegavis side (done in apps/vegavis)

Settings > Tool servers gets a built-in "Kaleidoscope" entry (off until the person
turns it on) pointing at `http://127.0.0.1:9223/mcp`. Turning it on pairs (and
"Pair With Kaleidoscope" / "Pair Again" do it later); until paired the button is
highlighted and Vegavis doesn't connect. A 401 clears the token and says to pair again. Tools
without `readOnlyHint` ask the person before running, as for any MCP server; the person
can "Always allow in this chat".
