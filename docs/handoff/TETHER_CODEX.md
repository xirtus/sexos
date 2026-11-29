# Tether for Codex (ChatGPT): driving the x17 from the Mac

Codex gets the same access to a live SexOS machine as Claude and Gemini, through the
same bridge and under the same rules. Nothing here lets an agent around SexOS's gates.

## The pieces
- **Tether app** (`apps/tether`) runs on SexOS, pairs with the Mac by PIN, and shows the
  agent chat, the capability tier (Observe / Dev / Full Control) and the F12 kill switch.
- **tether-bridge** (`tools/tether-bridge`) runs on the Mac: `serve` holds the link to the
  app and a local control port (127.0.0.1:7179); `mcp` is an MCP server over stdio that
  turns tool calls into SexOS RPCs; `call` is the same from a shell.
- **Spindle tether** (`sexwork/tether/tether_host.py`) is the older text channel into the
  Spindle terminal, used for `update`, `restart` and `hw`.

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
```

## 2. Codex inside the Tether app (chat on SexOS)
Start the bridge with Codex as the default agent, or pick it in the app:

```sh
tether-bridge serve --port 7178 --pin <PIN> --agent codex
```

In the app, click the Agent pill until it reads Codex, or type `/agent codex` (`/agent
chatgpt` works too). The choice is kept in `tether.cfg`. Each message runs
`codex exec --json` once; later messages resume the same Codex thread. Codex's own shell
is read-only (`-s read-only`): it acts on SexOS only through the bridge's MCP tools, which
it is given with `--caller codex`.

If the Codex CLI needs a model or other root options, pass them with `--codex-cmd`, for
example `--codex-cmd "codex -m gpt-5"`. A Codex error (signed out, model not available)
shows in the app's chat as `[codex] ...`.

## Checking it
- `cargo test --release --manifest-path tools/tether-bridge/Cargo.toml` runs the Codex
  backend against a stand-in `codex` (first run, tool call, reply, resume).
- On the x17: pick Codex, ask "what is the uptime?", and look for a `sysinfo` tool line in
  the chat and `codex:sysinfo` on the lease.
