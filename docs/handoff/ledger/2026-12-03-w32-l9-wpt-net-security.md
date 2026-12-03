# Wave 32 Lane 9 — WPT-Style HTTP & Network Security Conformance Suite

- **Date**: 2026-12-03
- **Branch**: `next-wave/w32-l9-wpt-net-security`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l9-kvm-scoreboard`
- **Scope**: `crates/sex-http/tests/wpt_http_security.rs`, `docs/handoff/ledger/2026-12-03-w32-l9-wpt-net-security.md`

## Summary

Added a 16-test WPT-style HTTP & Network Security integration conformance suite in `crates/sex-http/tests/wpt_http_security.rs` exercising `sex-http`'s real public crate APIs without modifying `crates/sex-http/src/lib.rs`:

1. **HTTP/2 & HTTP/3 Multiplexing, Priority, Flow Control & HPACK Dynamic Table (`h2_h3_mux`, `hpack_dynamic`)**:
   - `wpt_h2_multiplexing_weighted_priority_and_dependency`: Concurrent multiplexed streams, WDRR weighted priority scheduling, self-dependency rejection (`H2MuxError::ProtocolError`), and `PRIORITY` reprioritization.
   - `wpt_h2_flow_control_window_exhaustion_and_window_update`: Tight `SETTINGS_INITIAL_WINDOW_SIZE` stall, `WINDOW_UPDATE` increment-0 rejection, and `ack_recv` window replenishment flushing remaining bytes.
   - `wpt_h2_goaway_and_rst_stream_lifecycle`: `RST_STREAM` transition to `Closed` and `GOAWAY` rejection of new streams (`H2MuxError::GoingAway`).
   - `wpt_h3_multiplexing_zero_rtt_loss_recovery_and_migration`: `H3Session` 0-RTT ticket offering & acceptance, multiplexed bidi streams with out-of-order reassembly, RFC 9002 packet-threshold loss detection & retransmission, and WiFi -> Cellular CID-rotating migration with `PATH_CHALLENGE`/`PATH_RESPONSE` validation.
   - `wpt_hpack_dynamic_table_encode_decode_huffman_and_eviction`: RFC 7541 Appendix C canonical Huffman round-trip, EOS-in-data & invalid-padding rejection, stateful dynamic table reuse, `IndexingMode::NeverIndexed` isolation for `authorization`, FIFO eviction on `set_max_table_size`, and invalid index/size-update rejection.
2. **Connection Coalescing (`conn_coalesce`)**:
   - `wpt_conn_coalesce_san_match_and_ip_parity_required`: Exact & single-label wildcard SAN matching (`san_matches_host`), shared-IP + SAN parity coalescing, rejection of non-shared IP (`NoSharedIp`), SAN mismatch (`SanMismatch`), multi-level/broad/IP wildcards, and cleartext HTTP (`NotHttps`).
   - `wpt_conn_coalesce_421_misdirected_and_credential_isolation`: `421 Misdirected Request` origin blacklisting (`MisdirectedBlacklisted`), credential-partition & mTLS client-cert isolation (`CredentialsIsolated`), and `GOAWAY` draining exclusion.
3. **CookieJar & CHIPS Security Invariants (`cookie_jar`)**:
   - `wpt_cookie_jar_httponly_and_secure_transport_enforcement`: `HttpOnly` isolation from non-HTTP APIs (`HttpOnlyViolation`) and `Secure` transport enforcement (`InsecureOriginRejected`).
   - `wpt_cookie_jar_samesite_strict_lax_none_matrix`: `SameSite::{Strict, Lax, None}` matrix across `SameSite`, `CrossSiteTopLevelSafe`, and `CrossSite`, plus `SameSiteNoneRequiresSecure`.
   - `wpt_cookie_jar_domain_path_scoping_and_ordering`: Host-only vs `Domain=` matching, `DomainMismatch` rejection, path boundary matching (`/app` vs `/apple`), and RFC 6265 §5.4 longest-path-first ordering.
   - `wpt_cookie_jar_host_and_secure_prefix_invariants`: `__Secure-` (`SecurePrefixViolation` / `InsecureOriginRejected`), `__Host-` (`HostPrefixViolation`), and CHIPS `Partitioned` (`PartitionedRequiresSecure` + `top_level_site` isolation).
   - `wpt_cookie_jar_expiry_max_age_and_lru_eviction`: `Max-Age=0` deletion, clock-based expiry purging (`purge_expired`), and per-origin & global LRU eviction telemetry.
4. **Server-Sent Events (`sse_webtransport::SseParser`)**:
   - `wpt_sse_multiline_data_id_retry_comments_and_line_endings`: Multiline `data:` `\n`-joining, single leading space stripping, custom `event:`, persistent `id:` with U+0000 rejection, `retry:` ASCII-digit validation, `: comment` counting, and mixed `\r\n` / `\r` / `\n`.
   - `wpt_sse_bom_stripping_split_utf8_and_reconnection_last_event_id`: Byte-by-byte UTF-8 BOM stripping, split multi-byte UTF-8 & CRLF handling, EOF discarding of unterminated events, and `with_last_event_id` reconnection seeding.
5. **HTTP/3 WebTransport (`sse_webtransport::WebTransportSession`, `WtDatagram`, `WtCloseCapsule`, `WtCapsule`)**:
   - `wpt_webtransport_bidi_and_uni_streams_with_flow_control`: Bidirectional (`0x41`) & unidirectional (`0x54`) stream headers, concurrency limits (`StreamLimitReached`), stream & session credit enforcement (`FlowControlBlocked`), `FIN` (`StreamFinSent`), and cross-session rejection (`SessionMismatch`).
   - `wpt_webtransport_datagram_mtu_caps_and_session_close`: Quarter-stream-ID datagram round-trip, MTU cap enforcement (`DatagramTooLarge`), invalid/foreign session rejection, `DRAIN_WEBTRANSPORT_SESSION`, and `CLOSE_WEBTRANSPORT_SESSION` reason-length validation & state transition.

## Verification

- `cargo test -p sex-http --test wpt_http_security`: **16 passed, 0 failed, 0 ignored** (0 warnings in `wpt_http_security.rs`).
