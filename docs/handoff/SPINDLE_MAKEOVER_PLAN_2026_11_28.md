# Spindle makeover: feature-gap plan (2026-11-28)

Goal (Andreas): Spindle becomes a world-class modern tabbed terminal and shell, taking the
best of fish, zsh, bash, atuin, Warp, Ghostty, Kitty, WezTerm, Rio, Alacritty and Wave.
SexOS is not POSIX: the shell stays Spindle's own structured shell (`spindle-shell`),
programs talk to it over the console relay, and nothing here adds kernel code.

## Where Spindle is today

| Area | Have | Source |
|---|---|---|
| Tabs, split panes, focus keys, tab bar, status bar | yes | `crates/spindle-panes`, `apps/term` (workstream P1) |
| Structured pipelines (nushell-like) | yes | `crates/spindle-shell` (P8) |
| Syntax colouring while typing, unknown commands rose | yes | `highlight.rs` |
| Ghost autosuggestion (most recent history prefix, then top completion) | basic | `shell_ui::ghost_suggestion` |
| Accept ghost: Right/Ctrl+E all, Ctrl+F/Alt+Right one word | yes | `apps/term` |
| Up/Down prefix history search | yes, per pane | `history_search_prefix` |
| Ctrl+R fuzzy history | yes, per pane, text only | `fuzzy_search_history` |
| Tab completion menu (commands, flags, columns, paths, aliases) | yes | `complete.rs`, `shell_ui` |
| Aliases, `ll` `tree` `bat` `fetch` `which` | yes | `ergonomics.rs` |
| History survives a restart | **no** (500 lines in memory per pane) | |
| OSC 7/8/9/52/133/777, prompt jumps, select command output | yes | `sex-vt/osc.rs` |
| Search, hints, copy mode | yes | `sex-vt` |
| Kitty graphics + sixel | yes | `sex-vt/kitty.rs`, `sixel.rs` |
| Geist Mono / JetBrains Mono ligatures, wide chars, emoji fallback | yes | `sex-vt/render.rs` |
| 9 themes + `spindle.conf` live reload | yes | `sex_vt::theme`, `spindle-panes/config.rs` |
| Yarn sessions (detach / attach, like tmux) | yes | P2 |
| SSH panes and domains (WezTerm-style) | yes | P9 |
| Smooth scroll | yes | `render::Glide` |
| Bracketed paste, SGR mouse | yes | `sex-vt` |

## Gaps, by where the idea comes from

### Shell (fish, zsh, bash, atuin)

| # | Feature | From | Notes |
|---|---|---|---|
| S1 | **Persistent history with context**: command, folder, exit code, duration, time, pane session; shared by every pane and window | atuin, fish, zsh `SHARE_HISTORY` | File `spindle.history`, append-only lines, compacted at 10,000 |
| S2 | **Ranked autosuggestions**: same folder first, then most recent success; never suggest a command that was "not found" | fish | |
| S3 | **History search with filters**: all / this folder / this session, cycled with Ctrl+R; shows exit, duration and age per hit | atuin | |
| S4 | `history` with stats (`history stats`: top commands, failure rate) | atuin | |
| S5 | Abbreviations that expand on space (`abbr gs = ...`) | fish | |
| S6 | Frecency folder jump (`z name`) learned from history | zoxide, fish `z` | |
| S7 | Kill ring (Ctrl+K / Ctrl+Y / Alt+Y), undo (Ctrl+Z on the line, Ctrl+_), transpose | zsh/bash readline | |
| S8 | Multi-line editing (Alt+Enter new line, unbalanced brackets continue) | fish | |
| S9 | Vi mode (`edit-mode = vi`) | zsh, fish | |
| S10 | Syntax errors shown before Enter (unclosed quote, bad pipe) | fish | |
| S11 | Prompt: right prompt (duration, time), transient prompt (old prompts collapse to `>`) | p10k, starship | |
| S12 | Completion descriptions for programs' flags from their `--help` | fish | |
| S13 | Config file for the shell (`spindle.rc`: aliases, abbrs, `let`, functions) | all | |

### Terminal (Warp, Ghostty, Kitty, WezTerm, Rio, Alacritty, Wave)

| # | Feature | From | Notes |
|---|---|---|---|
| T1 | **Command blocks**: each command and its output is a block (OSC 133 marks we already keep): exit badge, duration, click to select, copy command / copy output, re-run, collapse | Warp | |
| T2 | Command palette for terminal actions (Ctrl+Shift+P) | Warp, WezTerm, Ghostty | |
| T3 | Quick terminal: Super+` drops a Spindle down from the top | Ghostty, iTerm, Wave | Shell hotkey |
| T4 | Kitty keyboard protocol (`CSI > u` progressive enhancement) | Kitty, Ghostty, WezTerm | Needed by modern editors |
| T5 | Synchronized output (mode 2026), focus events (1004), colored/curly underlines (SGR 4:3, 58) | Kitty, Ghostty, Alacritty | |
| T6 | Tab bar: folder/program titles with icons, a running/finished/failed dot, close button, drag to reorder, rename | WezTerm, Warp | |
| T7 | Broadcast input to all panes in a tab | iTerm, WezTerm | |
| T8 | Notification when a long command finishes in a background tab | Warp, Kitty | uses Bell |
| T9 | Vim-style Quick Select (Ctrl+Shift+Space already: extend patterns: hashes, IPs, paths) | Kitty, WezTerm | |
| T10 | Inline previews: `open` an image or Markdown file shows it in the block | Wave, Kitty icat | Kitty graphics exists |
| T11 | Unicode 15 widths, grapheme clusters, font fallback chain in config | Ghostty | |
| T12 | Frame latency gate (keypress to pixel) and damage-only repaint | Alacritty, Rio | measure first |
| T13 | Background image / blur, per-pane opacity | Rio, WezTerm | opacity exists |
| T14 | Workspaces / saved layouts (`spindle.layout`) | WezTerm, Wave | Session restore exists |
| T15 | AI command help (natural language to command) | Warp, Wave | later, opt-in, needs a local or remote model choice |

## Stages

1. **Stage 1 — history and suggestions (S1, S2, S3, S4).** New `spindle_shell::history`
   (no_std, host-tested). Spindle keeps one store for the window, appends to
   `spindle.history`, seeds each pane's Up/Down history from it, ranks ghosts by folder and
   success, Ctrl+R cycles All / Folder / Session and shows exit, duration and age.
   The prompt header shows real durations (programs included) in human units.
2. **Stage 2 — line editor (S5, S7, S8, S10, S11).** Kill ring, undo, abbreviations,
   multi-line, early syntax errors, right and transient prompt.
3. **Stage 3 — blocks (T1, T8) and tab bar (T6).** Built on the OSC 133 marks.
4. **Stage 4 — protocols (T4, T5, T11).** Kitty keyboard, mode 2026, underline styles.
5. **Stage 5 — palette, quick terminal, broadcast (T2, T3, T7), `z` (S6), `spindle.rc` (S13).**
6. **Stage 6 — previews, vi mode, flag descriptions, latency gate (T10, S9, S12, T12).**
7. Later, with Andreas: AI help (T15), background images (T13), layouts (T14).

Each stage: host tests in `crates/spindle-shell/tests` or `crates/sex-vt`, the term
QEMU gates on CI, then an over-the-air test on the x17 before merge (x17 rules).
