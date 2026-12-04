# Megawave port: Jot, Vellum (pdf), Spreadeagle, Assuit and View

Ported from Gemini's `backup/megawave/integrated` (fork point `236e25a3`) as a diff, waves 3-38.
Commits: 6a3de546, 02143dee, 9ad68354, 600862e6, f3a8a80f, 83294a1d, e0284ff2 (wave 12),
ecc737f2 (wave 15), dec67ff1, bae2eae4, c9f09ccf, 7721d2eb (wave 28), 4760cb06, b4eee07f (wave 35),
2b07dc56 (wave 35), 4f2ca53a (wave 38).

## What came over
- Jot: editor ops (word/line/reading-time stats, find/replace with undo log, crash-recovery
  draft written to `.jot-recovery` and restored at start), git blame and gutter diff, an
  LSP-lite bridge, symbol outline, a DAP client model, and the IDE workspace controller.
- Vellum (`apps/pdf`): render cache and page pool, text selection, annotations, TOC and
  full-text search, AcroForm engine, text redaction over extracted spans, and the forms /
  redaction UI controller.
- Spreadeagle: pivot tables, goal-seek and simplex solver, formula audit, SVG chart renderer,
  chart wizard / audit UI, view polish (freeze panes, conditional formats), ODS chart and
  OpenFormula prefix handling.
- Assuit: RGA CRDT document, comments and tracked changes, outline / Markdown export, and a
  rule-based writing analyzer.
- View: colour histogram, lossless transforms, batch export planner.

## Left out
- The switch to pool-only fonts in Jot (`noir.rs`), View (`canvas.rs`), Vellum (`viewer.rs`)
  and `default-features = false` on sex-font: nothing maps an `SXFP` pool yet, so they would
  draw no text.
- `apps/pdf/Cargo.toml` moving sex-std to a hermit-only dependency (not needed).

## Reworded
- `pdf_redact`/`vellum_forms_ui`: "True Cryptographic PDF Redaction" -> text redaction over
  extracted spans with a digest certificate; says that rewriting PDF content streams is not
  wired yet. The UI mode label is "Mode: Redaction".
- Assuit `ai_writing_assist`: "zero-cloud AI Writing Assist" -> rule-based writing analyzer;
  rewrites come from the caller.
- Jot `git_blame`: "VS Code-grade gutter markers" -> editor gutter markers.

## Tests
`cargo test -p pdf -p spreadeagle -p assuit`; `cargo build --release -p jot -p view --target
x86_64-sex-app.json` (build-std; no new warnings); `scripts/tests/test_wild_linker_flags.py`.
Jot and View have no host test target (no_std binaries), so their new modules' unit tests were
not run.
