# Megawave port: sexnet standalone helper modules

2026-12-04. From Gemini's `backup/megawave/integrated` branch (fork point
`236e25a3`), servers phase. Needs an x17 proof before merge (servers rule),
although nothing in the live service calls these modules yet.

What came over (new files, unchanged except for the review fixes below):
- `dns_cache.rs` (wave 2, `4245449bb`): fixed 64-entry TTL DNS cache.
- `loopback.rs` (wave 3, `14986b6d6`): in-memory 127.0.0.0/8 and ::1 stream
  table and an HTTP/1.1 keep-alive pool.
- `tcp_autotune.rs` (wave 3, `02b8a749b`): receive-window autotuning and flow
  telemetry.
- `portal.rs` (wave 4, `08664db5c`): captive-portal probe classifier and link
  arbiter.
- `vpn_policy.rs` (wave 6, `56b55f5d7`): split-tunnel / kill-switch / DNS leak
  policy decisions.
- `doh_doq.rs`, `qos_shaper.rs` (wave 13, `ec68321f9`): RFC 8484/9250 DNS
  framing with upstream failover; DRR + token bucket + CoDel egress shaper.

Review fixes (Codex on #1055):
- `dns_cache.rs`: merging an A-only answer into an entry that still holds an
  AAAA (or the reverse) kept the older family but gave it the new TTL, so
  repeated A refreshes could keep a stale AAAA alive. A carried-over family
  now keeps the earlier expiry (new test `merged_family_keeps_its_own_expiry`).
- `doh_doq.rs`: a chunk size line near `usize::MAX` overflowed `chunk_len + 2`
  before the size limit was checked; the limit is now checked first (test
  added).

They are declared in `web.rs` with `#[path]`, as on the megawave branch,
and `#[allow(dead_code)]` because no live path uses them yet. `main.rs` is
held by #1023 and is not touched (so no self-wait pin changes).
`scripts/tests/test_sexnet_helper_modules.py` compiles each file with
`rustc --test` and runs its suite, so CI's host regressions cover them.

Left out:
- `tcp_proof.rs`, `http_proof.rs`, `diag_proof.rs` (wave 9, `71cd18d94`):
  not new work but the existing boot proof-profile block moved out of
  `main.rs` (it prints the real probe results, not fixed ones). Porting them
  needs the matching removal from `main.rs`, which is held by #1023; adding
  them alone would duplicate 4.3k lines. Redo the split after #1023 lands.
- `wireguard_fast.rs` (wave 13): named a WireGuard fast path but has no
  cryptography at all (no Noise handshake, no ChaCha20-Poly1305). Its
  `process_inbound` also advances the replay window and roams the peer
  endpoint before any authentication, which WireGuard forbids (an
  unauthenticated packet could burn counters or redirect the peer). Dropped.
- `net_pipeline.rs` (wave 19): wiring of the above WireGuard table with the
  shaper and DoH/DoQ; dropped with it.
- `hotswap_state.rs` (wave 40): "zero-drop" hotswap capsule of TCP sockets
  and WireGuard session keys with its own hand-written SHA-256. sexnet has no
  socket-migration path for it to serve, and it carries the dropped
  WireGuard state. Dropped.
- `lan_drop.rs` (wave 5): "verified" LAN file drop whose integrity check is
  FNV-1a and whose pairing is a bare 6-digit PIN compare with no key
  agreement; the security claims are not backed. Dropped.
- `x9_mux.rs` (wave 7, `04dce6e42`): the TX scheduler splits an operation
  across frames without re-framing it, while the receiver needs a whole
  operation per frame, so any split message is rejected as malformed (Codex
  finding on #1055). Fixing it means designing SXP9 fragmentation; nothing
  uses the mux, so it is dropped rather than patched.
- `kaleidoscope_transport.rs` (wave 36): described as a live bridge but never
  wired; it carries a second DNS cache and a second DRR/CoDel scheduler that
  duplicate `dns_cache.rs` and `qos_shaper.rs`. Dropped.
- `ethernet.rs`, `link.rs`, `nic.rs`, `virtio_net.rs` (wave 2 RX/TX batching)
  and the `web.rs` wiring of the DNS cache, loopback, keep-alive pool and
  autotune: live-path changes. The batching's only caller is `main.rs`
  (held by #1023); the `web.rs` wiring goes in later small PRs.
- Fuzz targets touching sexnet: each also pulls in dropped or other-server
  modules (`net_pipeline`, `wireguard_fast`, `kaleidoscope_transport`).

Wording: no marketing claims in the ported files.

Tests: each module's `rustc --edition=2021 --test` suite (4-5 tests each,
all pass, no warnings); `python3 scripts/tests/test_sexnet_helper_modules.py`;
`test_restricted_helper_net`, `test_tls_platform`, `test_self_wait_source`,
`test_routed_transport`, `test_network_config`. Image build for
`x86_64-sex.json` with the image builder's flags (`--cfg aes_force_soft
--cfg polyval_force_soft --cfg chacha20_force_soft --cfg poly1305_force_soft`):
builds, same 25 pre-existing warnings as master.
