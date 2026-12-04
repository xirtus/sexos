# Megawave port: spindle-shell, sex-vt and the Term command line

Ported from Gemini's `backup/megawave/integrated` (fork point `236e25a3`) as a diff.
Commits: 9476be0c, b3193cf0, 77baa888, 217995e7, c117cf74, b770062d, 77abb0c0 (spindle-shell
and Term), bce2ca53 / f27796e8 (wave 27, sex-vt kitty graphics and OSC 8/133).

## What came over
- spindle-shell: line editor (`editor`: emacs and vi modes, kill ring, undo, right prompt),
  job table and directory stack (`jobs`), structured pipeline verbs (math, group-by), CSV and
  Markdown formats, history additions, completion additions, `spindle.rc` loading
  (`Engine::load_rc`), and a Markdown skill registry (`ai_skills`: parses skill files and fills
  in `{{args}}`/`{{cwd}}`/`{{last_output}}`; it runs nothing itself).
- sex-vt: `kitty_graphics` and `osc_hyperlinks` modules; the renderer reuses its scratch buffers
  and blends without a division (exact /255, checked for every product).
- Term (`apps/term`): vi mode, kill ring and undo on the command line, the right-aligned
  duration/exit badge, `spindle.rc` at start, and the `z` command.
- Fuzz targets `fuzz_spindle_shell` and `fuzz_vt_escape`.

## Left out
- Term's own `render.rs` and its switch to pool-only fonts (commit ccfdfabf): nothing maps an
  `SXFP` font pool yet, so Term would draw no text. Term keeps `sex_vt::render`.
- `apps/spindle` modules (profiler trace, git diff UI, build watch, workspace tasks, GDB-RSP
  client, DWARF unwinder, crash dump analyzer, debugger UI): they only get built through
  `apps/spindle/src/main.rs`, which is held for #1023.

## Tests
`cargo test -p spindle-shell`, `cargo test -p sex-vt` (also with `render,ligatures`);
`cargo check -p term --target x86_64-sex-app.json` (build-std); `cargo check` of both fuzz
targets. `scripts/program_term_gate.py` needs a booted image and was not run here.
