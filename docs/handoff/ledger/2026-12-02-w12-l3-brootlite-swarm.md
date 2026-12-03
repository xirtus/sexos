# Wave 12, Lane 3 — Brootlite P2P Swarm Scheduler, Addon Sandbox & Smart Subtitles

- **Branch**: `next-wave/w12-l3-brootlite-swarm`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Write Scope**: `apps/brootlite/`, `docs/handoff/ledger/2026-12-02-w12-l3-brootlite-swarm.md`

## Summary of Changes

### 1. P2P Swarm Piece Scheduler & Tit-for-Tat Peer Unchoker (`apps/brootlite/src/swarm_sched.rs`)
- Pure `#![no_std]` + `alloc` module wired into `apps/brootlite/src/main.rs`:
  - **`SwarmPieceScheduler`**: Hybrid sequential-first + rarest-first piece scheduler prioritizing:
    1. Playback head buffer window `[playhead .. playhead + head_window]` strictly sequentially (supporting instant reprioritization on `set_playhead` seek).
    2. Moov-atom / MKV cues tail pieces `[total_pieces - tail_window .. total_pieces]` for instant video seek metadata.
    3. Rarest-first piece selection across the remaining swarm using live per-piece availability counts.
    4. Endgame duplicate-request mode (spreading duplicates evenly by fewest in-flight requests, then priority tier) with cancel-on-arrive `CancelRequest` generation via `mark_piece_complete`.
  - **`TitForTatScheduler`**: Peer unchoke/optimistic-unchoke scheduler with integer EWMA download/upload rate tracking (`ewma_u64`), inactivity-based snub detection (`detect_snubs`), periodic regular unchoke ranking (leeching by download rate, seeding by upload rate), and rotating optimistic unchoke slot.
- Added 5 host unit tests (`rustc --test`).

### 2. Capability-Scoped Addon Sandbox & Multi-Addon Fan-Out Router (`apps/brootlite/src/addon_sandbox.rs`)
- Pure `#![no_std]` + `alloc` module wired into `apps/brootlite/src/main.rs`:
  - **Manifest Parser (`parse_manifest_json`)**: Dependency-free JSON manifest parser declaring `allowed_domains` (exact hosts and strict `*.domain` subdomains, rejecting bare `*` wildcards), `resources` (`catalog`, `meta`, `stream`, `subtitles`), `max_timeout_ms`, `max_response_bytes` (capped against hard sandbox ceilings), and `allow_http`.
  - **Permission Gate (`SandboxGate`)**: Rejects undeclared hosts, disallowed schemes, URL credentials, raw and percent-encoded path traversal (`..`, `%2e%2e`, `\`, `%5c`, `%00`), undeclared resources, excessive timeouts, and oversized payloads.
  - **Multi-Addon Fan-Out Router (`AddonRouter`)**: Per-addon circuit breaker (`Closed` / `Open` / `HalfOpen` with cooldown probing) and EWMA latency ranking (`plan_fanout`) that validates every constructed URL through `SandboxGate`.
- Added 3 host unit tests (`rustc --test`).

### 3. Smart Subtitles Engine (`apps/brootlite/src/smart_subs.rs`)
- Pure `#![no_std]` + `alloc` module wired into `apps/brootlite/src/main.rs`:
  - **Parsers**: Auto-detecting `SRT`, `WebVTT` (handling `STYLE`/`NOTE`/`REGION`, short `MM:SS.mmm` timestamps, and cue settings), and `ASS/SSA` (dynamic `[Events]` `Format:` column resolution, `\N`/`\h` expansion, comma preservation in `Text`).
  - **Style Tag Stripping**: Strips HTML/WebVTT `<...>` tags and ASS `{...}` override blocks, and decodes common HTML entities (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&#39;`, `&apos;`, `&nbsp;`).
  - **`SubtitleTrack`**: `O(log N)` binary-search millisecond lookup (`cue_at`, `next_cue_after`) and `O(log N + k)` overlapping cue lookup (`active_cues_at`) via prefix-max end timestamps, positive/negative `shift_offset_ms`, and exact `u128` rational FPS drift resync (`resync_23976_to_25` / `resync_25_to_23976` via `24000/1001 <-> 25/1`, plus `resync_fps_milli` and `resync_fps_rational`).
- Added 5 host unit tests (`rustc --test`).

## Verification Results

- `rustc --test --edition 2021 apps/brootlite/src/swarm_sched.rs`: **PASS** (5 passed, 0 failed)
- `rustc --test --edition 2021 apps/brootlite/src/addon_sandbox.rs`: **PASS** (3 passed, 0 failed)
- `rustc --test --edition 2021 apps/brootlite/src/smart_subs.rs`: **PASS** (5 passed, 0 failed)
- `cargo check --manifest-path apps/brootlite/Cargo.toml --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 warnings in `brootlite`)
