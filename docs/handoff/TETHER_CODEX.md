# Tether for Codex (ChatGPT): driving the x17 from the Mac

Codex gets the same access to a live SexOS machine as Claude and Gemini, through the
same bridge and under the same rules. Nothing here lets an agent around SexOS's gates.

## The pieces
- **Tether app** (`apps/tether`) runs on SexOS, pairs with the Mac by PIN, and shows
  separate Antigravity, Claude, and Codex chats, the capability tier (Observe / Dev /
  Full Control), and the F12 kill switch.
- **tether-bridge** (`tools/tether-bridge`) runs on the Mac: `serve` holds the link to the
  app and a local control port (127.0.0.1:7179); `mcp` is an MCP server over stdio that
  turns tool calls into SexOS RPCs; `call` is the same from a shell.
- **Spindle tether** (`sexwork/tether/tether_host.py`) is the older text channel into the
  system console. The app's `console` RPC (MCP `sexos_console`) now runs the same command
  lines (`update URL`, `restart`, `hw TEXT`, `wifi`...) through Files' console desk, so the
  app alone is enough; the script stays as a fallback.

## Rules every agent keeps
- SexOS decides. Every RPC is checked against the tier the person set in the app; F12
  stops everything. Remote callers are refused for disk and boot writes (`install go`,
  `graft go`, `format`, `mkfs`): the person types those at the machine.
- Pairing is by the PIN `serve` prints; never put the PIN in a commit or a chat.
- Name yourself with `--caller codex`: SexOS shows `codex:<method>` on the hardware lease,
  so the person sees which agent holds it. Mutating RPCs take one lease at a time.
- Overwriting a big file in place is unreliable before the sexfs fix (#909): until the
  x17 runs an image with it, `fs_delete` then `fs_write` then `fs_stat`.

## 1. Codex as an operator on the Mac (MCP)
Add the bridge to `~/.codex/config.toml` (the bridge's `serve` must be running):

```toml
[mcp_servers.sexos-tether]
command = "/Users/xmacbookm5/Projects/Sex/sexwork/bridge/tether-bridge"
args = ["mcp", "--control-port", "7179", "--caller", "codex"]
```

Then in Codex the `sexos_*` tools are available: status, sysinfo, logs, servers, fs_list,
fs_read, fs_write, exec, input, silk, screenshot, hotswap, ota_push, snapshot_create,
snapshot_restore and wave_review. `call` also reaches RPCs with no MCP tool yet, such as
`fs_stat` and `fs_delete`. From a shell:

```sh
tether-bridge call status --caller codex
tether-bridge call fs_stat '{"path":"/bin/loom"}' --caller codex
tether-bridge call exec '{"command":"quil"}' --caller codex
tether-bridge call console '{"line":"hw wifi"}' --caller codex
tether-bridge call console '{"line":"update http://192.168.1.177:8151/"}' --caller codex
tether-bridge call console '{"line":"restart"}' --caller codex
```

`console` needs Full Control and a running system console (Whorl; Super+Enter opens
it). It answers `{"code":N,"output":"..."}`, or `still_running` with the output so far
after `timeout_ms` (default 120 s, at most 300 s). On SexOS the same lines work in the
app's chat as `/run LINE` (or `$ LINE`), `/update URL`, `/restart`, `/hw TEXT`.

## 2. Codex inside the Tether app (chat on SexOS)
Start one bridge for all three agents:

```sh
tether-bridge serve --port 7178 --pin <PIN>
```

In the app, select the Codex chat or type `/agent codex` (`/agent chatgpt` works too).
The selected chat is kept in `tether.cfg`. Antigravity, Claude, and Codex each retain
their own ACP session, messages, pending turn, and permission prompt while another chat
is visible. One SexOS connection carries all three chats: no extra `:1234` port or
second `serve` process is needed. Each Codex message runs
`codex exec --json` once; later messages resume the same Codex thread. Codex's own shell
is read-only (`-s read-only`): it acts on SexOS only through the bridge's MCP tools, which
it is given with `--caller codex`.

If the Codex CLI needs a model or other root options, pass them with `--codex-cmd`, for
example `--codex-cmd "codex -m gpt-5"`. A Codex error (signed out, model not available)
shows in the app's chat as `[codex] ...`.

## Checking it
- `cargo test --release --manifest-path tools/tether-bridge/Cargo.toml` runs the Codex
  backend against a stand-in `codex` (first run, tool call, reply, resume).
- On the x17: open all three chats, send a different prompt in each, switch while the
  replies arrive, and confirm each reply and permission prompt stays in its chat.
  In Codex, ask "what is the uptime?" and look for a `sysinfo` tool line in its chat
  and `codex:sysinfo` on the lease.

## DeepSeek and independent agent controls

The native Tether app and Mac bridge now support Gemini, Claude, Codex, and DeepSeek
on one authenticated connection. A chat tab selects the visible conversation. Use
**Start** or **Stop** beside the tabs to control the selected agent independently.
The choices persist when Tether reconnects. The commands are
`/agent start deepseek` and `/agent stop deepseek`, and accept the other agent names too.

For DeepSeek, the Mac bridge uses the local `claude-deepseek` launcher. It reads
the launcher at `~/.local/bin/claude-deepseek` when present, or resolves it through
`PATH`. Override that path with `--deepseek-cmd /path/to/claude-deepseek`.
The launcher supplies its DeepSeek credential on the Mac. Claude keeps its own backend.
DeepSeek is identified as `deepseek` on Tether device requests, which still go through
the capability gate, exclusive mutating lease, and kill switch.

Update both the Mac bridge and the native app to use the fourth lane. A new
app paired to an older bridge can still open the three original chats.
