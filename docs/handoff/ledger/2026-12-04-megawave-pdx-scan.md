# Megawave port: key-instruction scan skips 32 bytes at a time

Ported from Gemini's `backup/megawave/integrated` (fork point `236e25a3`), commit abe794f1
("32B SWAR opcode scan"; the kernel x2APIC/TSC-deadline parts of that commit are not here).

`sex_pdx::program_code::Scan::feed`, which the loader and JIT seal use to refuse WRPKRU,
XRSTOR and XRSTORS, now checks four 8-byte words per step for a 0x0F byte and then stops at
the exact 0x0F byte instead of the start of its word. Same signature, same results.

## Left out
The app touch-ups that came with the sex-font pool change (Quil, Talk, Tailor, Bodice, Crush,
Drag, Needle, Filigree, Peek, Shuttle, Aftercare, Corset, Crossdress, Gossip, Hookup and the
`default-features = false` lines in Batik, Burlesque, Climax, Gestalt, Tassel, sex-app): they
resolve fonts only from an `SXFP` pool that nothing maps yet, so those apps would draw no text.

## Tests
`PROPTEST_CASES=50000 cargo test --release --manifest-path fuzz/models/Cargo.toml --test
model_program_code` (reference byte-by-byte scan, random splits, primed boundaries);
`cargo test -p sex-pdx --test program_image --test a11y --test cabaret_omatools --test speech_voice`.
