# V8 streaming source decoder on SexOS

V8's UTF-8 scanner character stream calls `unibrow::Utf8::ValueOfIncremental`, which feeds bytes to `Utf8DfaDecoder::Decode`. This port builds that decoder from V8 12.4.254.21, commit `8ab91836885699b9ef686c3a30df4778501ef7d1`. The decoder header and license under `../upstream/src/third_party/utf8-decoder` are verbatim upstream files. [Scanner](https://github.com/v8/v8/blob/8ab91836885699b9ef686c3a30df4778501ef7d1/src/parsing/scanner-character-streams.cc) · [Unicode adapter](https://github.com/v8/v8/blob/8ab91836885699b9ef686c3a30df4778501ef7d1/src/strings/unicode-inl.h) · [Decoder](https://github.com/v8/v8/tree/8ab91836885699b9ef686c3a30df4778501ef7d1/src/third_party/utf8-decoder).

`SourceDecoder` provides strict incremental decoding. Its caller supplies one byte at a time, reads completed Unicode scalars, and can check for a truncated final sequence. The probe covers embedded NUL, two- through four-byte scalars, overlong sequences, surrogates, out-of-range values, stray continuation bytes, and truncated input. The integration covers source-byte decoding. A script parser and isolate are separate dependencies.

Run from the repository root with Clang, LLD, Python, QEMU, and a SexOS ISO containing the program-store launcher.

```sh
ports/v8/utf8/check.sh /tmp/v8-utf8-build
SEXOS_GATE_MEMORY=4G python3 scripts/v8_utf8_guest_gate.py \
  --iso /path/to/sexos.iso --elf /tmp/v8-utf8-build/v8utf8 \
  --out /tmp/v8-utf8-proof
```

Use a fresh proof directory. The first command runs the host vectors and cross-links the same probe into an x86-64 freestanding PIE. The guest reports its result through the SexOS task-finish syscall. The gate checks the terminal result against the loaded ELF's task ID and saves the serial log and ELF digest.
