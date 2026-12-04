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

Review fixes (Codex review on the PR):
- Security: both cookie jars (`cookie_jar::CookieJar` and
  `web_security_policy::PartitionedCookieJar`) accepted a public-suffix
  `Domain` such as `com`, letting one site set cookies for others. A
  public-suffix `Domain` is now refused unless it equals the request host (then
  the cookie is host-only), per RFC 6265 §5.3 step 5.
- Security: `registrable_domain` used a two-label fallback, so
  `alice.github.io` and `bob.github.io` were the same site. It now uses the
  Mozilla Public Suffix List through the `psl` crate (ICANN and private
  sections), the same crate sex-fetch and sex-shields already use; sex-http
  gains it as a dependency. `is_public_suffix` is shared with the cookie jar.
- Security: an insecure origin could shadow a Secure cookie by writing the same
  name with a different path or domain attribute. Both jars now refuse an
  insecure write when a Secure cookie of that name has an overlapping domain and
  the new path falls under its path (RFC 6265bis §5.7).
- `HttpCache` picked the lexicographically first matching `Vary` entry; lookup
  and `revalidate_304` now use the newest matching one.
- `H2Mux` passed DATA padding through to the application. Padding is validated
  (PROTOCOL_ERROR when too long or the pad length is missing) and stripped,
  while flow control still counts the whole payload; HEADERS padding is
  stripped the same way.
Each fix has a test. The kaleidoscope target build and both fuzz targets were
rerun after the fixes.
