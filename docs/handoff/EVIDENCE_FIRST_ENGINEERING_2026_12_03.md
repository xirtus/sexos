# Evidence-first engineering for SexOS

User direction, 2026-12-03: **avoid guesswork when a map exists; seek a map when it does not; use a hypothesis only after collecting the available answers.** Apply this across future SexOS work, not only the NVIDIA driver.

Before a hardware or compatibility change, search existing receipts, raw captures, matching-version public source, specifications, and reproducible tests. Compare exact bytes, registers, state transitions, or measurements with SexOS. Record the source version and separate observation from inference.

If the needed fact is missing, design the smallest bounded capture that can answer it. Save raw evidence, extractor, hashes, trace-loss counts, and the precise question. Reuse existing captures before asking for another boot. Change one supported variable at a time when practical, verify on host and hardware, and preserve DMA/recovery state after an uncertain GPU result.

When evidence cannot settle a question, label the proposed change as a hypothesis, say what would disprove it, and avoid claiming a source-backed design is hardware-validated. The x17 GA104 v153–v160 sequence in PR #1020 illustrates this method: each run narrowed one R535 precondition while retaining backing on failure.
