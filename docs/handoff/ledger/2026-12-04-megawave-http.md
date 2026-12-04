# Megawave port: sex-http modules

2026-12-04. New host-tested modules from Gemini's `backup/megawave/integrated`
branch (fork point `236e25a3`), brought over as a diff onto master. They are
library modules with their own tests; the browser's HTTP path does not call
them yet.

What came over:
- `h2_h3_mux` (HTTP/2 frame codec and weighted stream multiplexer, plus a
  sans-I/O HTTP/3 session model; wave 10, `cb89ce5ab`).
- `conn_coalesce`, `hpack_dynamic` (wave 16, `6152cb3c1`).
- `cookie_jar`, `sse_webtransport` (wave 24, `ece079c0c`).
- `http_cache_compress` (gzip/deflate decoding; brotli and zstd only for
  uncompressed/raw blocks, as its doc says), `tls13_trust_hsts`,
  `web_security_policy` and the `wpt_http_security` test (wave 32).
- `lib.rs` gains the module list and `pub use h2_h3_mux::*`.
- Fuzz: `fuzz_h2_h3_mux` and `fuzz_http_cache_cors_csp_tls` with their seeds and
  `[[bin]]` entries (sex-http was already a fuzz dependency).

Reworded:
- `tls13_trust_hsts`: "Trust Verification" became "Trust Policy", and the doc
  says it does no signature cryptography (the `signature_valid` flags on
  certificates, OCSP responses and SCTs are inputs from the caller).
- `hpack_dynamic` "Full RFC 7541" lost "Full". `wpt_http_security.rs` says it is
  hand-written cases modelled on WPT, not the upstream suite, with no
  pass-rate figure.

Fixed on the way (found by running the fuzz targets):
- `HstsStore::upgrade_url` sliced `url[..7]` and panicked when a multi-byte
  character crossed byte 7; it compares bytes now. Test added.

Left out (to follow once the other slices land):
- Kaleidoscope's `live_fetch_pipeline` (uses these modules and sex-web's), see
  the web/media slice.
- Fuzz targets that also need other slices' or lanes' modules:
  `fuzz_hpack_wasm_opt`, `fuzz_kaleidoscope_http_media`, `fuzz_av1_opus_sse_glb`,
  `fuzz_qupid_tether_fetch_brootlite`.

Checks: `cargo test -p sex-http` (host); release build of `apps/kaleidoscope`
(the image consumer of sex-http) for `x86_64-sex.json` with the stage's
`--cfg aes_force_soft --cfg polyval_force_soft`; the two fuzz targets built
without sanitizer (debug assertions on), run over their seeds and fuzzed 60-90 s
each, clean after the fix above.
