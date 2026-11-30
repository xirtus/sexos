# 2026-12-01 Vellum text selection and page timing

- Drag across a page in either direction to select text. Ctrl+C requests a clipboard copy. Ctrl+H highlights the selection and Ctrl+S writes the incremental PDF. The viewer extracts only the selected page until a document search needs the others.
- The host round-trip test selects the word PARAKEET backwards, saves its highlight alongside a note and form values, reopens the resulting bytes, and checks the rendered highlight.
- A release-mode benchmark renders all 20 distinct 1920 × 1080 pages, each with 32 lines of Helvetica, and counts nonwhite pixels. On the Apple Silicon host, the original pixel conversion measured 2.77 ms median, 6.10 ms p95 and 7.68 ms maximum. The packed conversion measured 2.72 ms median, 3.97 ms p95 and 5.35 ms maximum. Both single runs clear 50 ms. These timings exclude file open and window presentation. Guest timing and clipboard delivery remain unverified.
- Run the benchmark with `cargo test --locked --release -p pdf twenty_text_pages_at_1080p -- --ignored --nocapture`.
