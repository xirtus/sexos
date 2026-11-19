# Issue draft: Residual EPUB spine amplification slows Bodice's open/reflow to seconds

**Status**: draft prepared locally on 2026-11-19 (D-2); for Andreas to file on GitHub if he agrees.

**Severity**: Medium (availability / responsiveness; no memory-safety violation).
**Affected**: `crates/sex-ebook` (`epub::read`, `layout::paginate`), app: Bodice.
**Follow-up of**: #302 (`sex-ebook` / Bodice EPUB `<spine>` amplification DoS), partially fixed by
commit `8c1578df4` (PR #312: `SPINE_MAX`, `BOOK_MAX`, identical-`itemref` dedupe).

## Repro

- File: `fuzz/repros/round6/bodice-epub-spine-amplification-residual.epub`
  (12,860 bytes; identical bytes to the round-3 repro for #302).

Run it through the fuzzing target (ASan build):

```bash
cargo fuzz run fuzz_bodice_epub fuzz/repros/round6/bodice-epub-spine-amplification-residual.epub
```

## Observed behaviour (current master, M-series Mac)

- One input takes **10.5 s** in the ASan+libFuzzer build and **4.1 s** in a build without
  sanitizers (`cargo fuzz run --sanitizer none ...`), all inside a single `fuzz_target!`
  invocation.
- The benign 3,086-byte seed EPUB for the same target executes in <1 ms, i.e. the slowdown is
  driven by the input structure, not by fixed per-run cost.

## Mechanism (from reading `crates/sex-ebook/src/epub.rs`)

The #312 fix dedupes spine entries only when repeated `<itemref>`s resolve to the *same*
manifest `Item` pointer. A crafted package can still amplify by declaring many **distinct**
manifest items (different `id`s) that all point to the **same** `href` (here `c.xhtml`). Each
such item becomes its own spine entry, so `epub::read` runs `z.read(href)` + `sex_xml::html`
blocks conversion once per entry, and `layout::paginate` then reflows the same chapter text once
per duplicated chapter (six times per input in the fuzz target, across several page sizes).
`BOOK_MAX` (128 MiB) is a total-bytes budget that only counts each `z.read` result against it
via `saturating_sub`, so a small chapter re-read many times stays under budget; `SPINE_MAX`
(10,000) is far above what is needed to produce multi-second open+reflow with a ~12 KB chapter.

## Suggested fix direction (for the owner)

- Dedupe the spine on the resolved `href` (path) as well as the item pointer, or drop the
  per-entry `z.read` + conversion duplication by memoizing chapter bytes/blocks per `href`.
- Cap the *total work* of the read loop (e.g. count of entries actually read, or bytes parsed
  per member) rather than only the per-read byte budget.
- Optionally lower `SPINE_MAX` to something a book realistically needs (real EPUBs are in the
  hundreds, not thousands) so the worst case stays interactive.

## Where this came from

Round-6 fuzz campaign (D-2, 2026-11-19): 27/27 targets smoke-passed, ~326M ASan+libFuzzer inputs
across the docx/xlsx/EPUB/torrent/archive targets with **zero** new crashes; re-running every
previously committed repro (rounds 2-5 + root) showed 23 of 24 are fixed on master, leaving only
this residual #302 amplification. Fixing it would close out the last known open item from the
fuzz suite's filed issues.
