# SexOS File & Parser Fuzzing Suite

Standalone `cargo-fuzz` targets for host-side fuzz testing of SexOS untrusted file, protocol, and format parsers.

Uses `libfuzzer-sys` with AddressSanitizer (`-Zsanitizer=address`) and LLVM coverage counters (`-Cpasses=sancov-module`).

## Targets

| Target | Target Crate(s) | Format / Functionality Covered |
|---|---|---|
| `fuzz_archive` | `crates/sex-archive` | ZIP (deflate/zstd/xz/lzma/stored, zip64), TAR (ustar/pax/gnu), 7z, `.tar.gz`, `.tar.zst`, `.tar.xz`, decompression limits, path sanitation |
| `fuzz_docx_xlsx_ooxml` | `crates/sex-archive`<br>`crates/sex-html` | OOXML container structure (`.docx`, `.xlsx`), `[Content_Types].xml`, `_rels`, document/sheet XML fragments |
| `fuzz_pdf` | `crates/vellum-edit` | PDF lexer, cross-reference tables (`xref`), object streams, COS types, stream filters, AcroForm fields, signatures, incremental save |
| `fuzz_volumes` | `crates/sex-volumes` | MBR and GPT partition tables, FAT12/FAT16/FAT32, exFAT, ext4, and NTFS filesystems over simulated block devices |
| `fuzz_image` | `crates/sex-image`<br>`crates/gaze-codecs` | PNG, JPEG, GIF (including animated multi-frame), BMP, TIFF, EXIF metadata, Camera RAW embedded previews |
| `fuzz_html_css` | `crates/sex-html` | HTML5 DOM tokenizer and tree builder, CSS stylesheet parser and cascade, URL resolver and fragment parser |
| `fuzz_http_hpack` | `crates/sex-http` | HTTP/1.1 wire framing and headers, HTTP/2 HPACK header block decompression, HTTP/2 connection and stream frames |
| `fuzz_mail` | `crates/sex-mail` | RFC 5322 email headers, MIME multipart boundaries and parts, RFC 2047 encoded words, base64 decoding |
| `fuzz_font` | `crates/sex-font` | TrueType and OpenType font SFNT tables (head, hhea, hmtx, cmap, glyf, loca, GPOS), metrics, and outline rasterization |
| `fuzz_torrent` | `sex-torrent` (PR #236) | Bencode decoding, integer overflow bounds, list/dict recursion limits, Magnet URI parsing, wire protocol packet framing |
| `fuzz_kodi_xml` | `sex-kodi` (PR #251) | Kodi addon XML unescaping, element/attribute parsing, Debian/Kodi version comparator, zip addon package unpack |
| `fuzz_docx_office` | `crates/sex-office`<br>`wordcraft-engine` (PR #224) | DOCX OOXML ZIP part extraction, Office Pen/Canvas rendering coordinates, integer overflow checks (`x * 256`, `cx + cw`), alpha blending |
| `fuzz_xlsx_office` | `crates/sex-office`<br>`apps/spreadeagle`<br>`gridcraft-engine` (PR #219) | XLSX OOXML ZIP part extraction, spreadsheet column name arithmetic (`col + 1` overflow checks), formula tokenization |
| `fuzz_spreadeagle_xlsx_ods` | `apps/spreadeagle`<br>`gridcraft-engine` | Spreadeagle XLSX and ODS import engines, raw archive bytes and structured uncompressed ZIP wrapping sheets, formulas, cells, and manifest |
| `fuzz_assuit_docx` | `apps/assuit`<br>`wordcraft-engine` | Assuit DOCX document import and layout engine, raw bytes and structured ZIP wrapping document.xml, styles, and numbering |
| `fuzz_bodice_epub` | `crates/sex-ebook`<br>`apps/bodice` | Bodice EPUB 2/3 container, OPF package, NCX/nav TOC, XHTML chapter text reflow and page pagination |
| `fuzz_gossip_feed` | `crates/sex-feed`<br>`apps/gossip` | Gossip RSS 2.0 / Atom feed parser, podcast enclosures, OPML import/export, subscription list and read state serialization |
| `fuzz_swingers_bencode` | `crates/sex-torrent`<br>`apps/swingers` (PR #236) | Bencode decoding (`decode`, `decode_prefix`), integer overflow bounds, canonical round-trip verification, and torrent metainfo decoding |
| `fuzz_kaleidoscope_ext_package` | `crates/sex-extensions`<br>`crates/sex-shields`<br>`apps/web` | Extension packages: `.crx` (v2/v3) and ZIP archives, uncompressed/deflate inflation, top-folder strip, manifest/locale/ruleset loading, path sanitation invariants |
| `fuzz_kaleidoscope_ext_manifest` | `crates/sex-extensions` | Manifest V2/V3 JSON parsing, BOM and comment stripping, `__MSG_` localization, match patterns, content scripts, clean path invariants |
| `fuzz_kaleidoscope_ext_dnr` | `crates/sex-extensions`<br>`crates/sex-shields` | declarativeNetRequest ruleset conversion to Shields filters, filter option injection & cosmetic smuggling verification, Shields engine check/hidden/css/exceptions |
| `fuzz_burlesque_pptx` | `crates/burlesque-core` | Burlesque OOXML PPTX deck import, structured slide/theme/notes XML, slide software rendering and dual-pane presenter view |
| `fuzz_batik_psd` | `crates/batik-core` | Photoshop PSD multi-layer parser, raw/PackBits channel decoding, limits admission, canvas layer composition and flattening |
| `fuzz_bt_gatt` | `crates/sex-bt`<br>`servers/cufflinks` | HCI command/event/ACL framing, EIR/AD reports, L2CAP fragmentation/reassembly & signaling, ATT (`CID_ATT`) PDU handling, SMP LE Secure Connections, SSP, Intel `.sfi`/`.ddc` & firmware pack parsers |
| `fuzz_bt_hid_touch` | `crates/sex-hid-touch` | HID report descriptor parser, HID-over-I2C descriptors and framed input/feature reports, multi-touch contact decoding, gesture recognizer, and touchpad session state machine |
| `fuzz_bt_hid_pointer` | `servers/sexusb/src/hid.rs` | HID boot/report-mode mouse, gaming pointer, and absolute tablet report descriptor parser, arbitrary-width bitfield extraction, and screen scaling |
| `fuzz_swingers_rpc` | `crates/sex-torrent`<br>`apps/swingers` | Swingers Transmission HTTP/1.1 & chunked framing, Basic Auth, `Host` DNS-rebinding & CSRF checks, JSON/Base64 codecs, legacy RPC & JSON-RPC 2.0 `torrent-add`/`torrent-get`/`torrent-set`/`session-*` handlers |
| `fuzz_tls` | `crates/sex-tls` | Controlled lab `embedded-tls` TLS 1.3 and public-web `rustls` (`open-web`) TLS 1.2/1.3 record framing, handshake state machines, and certificate verification |
| `fuzz_dtls` | `crates/sex-dtls` | DTLS 1.2 (RFC 6347) record/handshake/fragment parsing, client & server state machines (with/without HelloVerifyRequest), X.509 P-256 public key & SDP fingerprint parsing |
| `fuzz_srtp` | `crates/sex-srtp` | SRTP/SRTCP (RFC 3711 / RFC 7714) header parsing, AES-128-CM HMAC-SHA1-80/32 and AEAD-AES-128-GCM unprotect/protect, ROC estimation, and 64-packet replay window |
| `fuzz_rtp` | `crates/sex-rtp` | RTP packets and 1/2-byte header extensions, compound RTCP (SR/RR/SDES/BYE/NACK/PLI/FIR/REMB/TWCC), Opus/VP8/VP9/H.264 depacketizers, jitter buffer, and BWE |
| `fuzz_sdp` | `crates/sex-sdp` | WebRTC JSEP SDP session/media parser, typed attributes (BUNDLE, ICE, DTLS fingerprint, rtpmap, fmtp, extmap, simulcast, rid, candidate), and round-trip rendering |
| `fuzz_ice` | `crates/sex-ice` | STUN message decoder, HMAC integrity & CRC32 fingerprint checks, TURN ChannelData & TCP framer, TURN client, and ICE agent UDP/stream state machines |
| `fuzz_wg` | `crates/sex-wg` | WireGuard (`Noise_IKpsk2`) handshake initiation/response, cookie reply, and encrypted transport data packet handling |
| `fuzz_ssh` | `crates/sex-ssh` | SSH wire reader, OpenSSH Ed25519 key & host-key signature verification (Ed25519/ECDSA-P256/RSA), version banner, binary packet framing, and KEX/auth client state machine |
| `fuzz_dav` | `crates/sex-dav` | WebDAV/CalDAV/CardDAV XML parser, 207 multistatus responses, color/URL/UID/account parsers, and discovery/sync engine |
| `fuzz_wifi_eapol_sae` | `crates/sex-wifi` | WPA2/WPA3 EAPOL-Key 4-way & group handshake supplicant, WPA3 SAE commit/confirm, RSNA extraction, 802.11 management/RSN/CCMP frame parsers |
| `fuzz_bt_hci_l2cap` | `crates/sex-bt` | Bluetooth HCI command/event/ACL framing, L2CAP fragmentation/reassembly/signaling/channels, and L2CAP-carried SDP, RFCOMM, AVDTP, AVRCP, HFP, HID/HIDP, and SBC parsers |
| `fuzz_sexgate_sftp` | `crates/sexgate-core` | sexgate's SFTP v3 server after login, every request type against an in-memory tree that fails on any call outside the key's `cap://sexfiles` grant or with an uncleaned path; cap parser and path cleaner invariants |
| `fuzz_sexgate_x9` | `crates/sexgate-core` | X9 file operations over xsh (`CapFiles` namespace, staged uploads, `X9Stream` framing) held to the key's caps |
| `fuzz_sexgate_shell` | `crates/sexgate-core`<br>`crates/spindle-shell` | The Qlue shell sexgate serves over xsh (`CapHost`): built command lines and raw terminal bytes, every file call checked against the caps |
| `fuzz_l10n_ftl` | `crates/sex-l10n` | Fluent catalogues as a language pack delivers them, every message formatted with arguments; output bounded (no reference blow-up); culture formats |
| `fuzz_program_rules` | `crates/sex-program-rules` | The kernel's program rules: private page retirement/restore (all checks before any change), Denim loans and take-out/bring-in round trip, lifecycle and activation grants |

## Usage

### Prerequisites
- Nightly Rust toolchain: `rustup toolchain install nightly`
- `cargo-fuzz`: `cargo install cargo-fuzz`

### Running Fuzz Targets
Run a specific target for 60 seconds with a 2 GB RSS limit:
```bash
cargo +nightly fuzz run fuzz_archive -- -max_total_time=60 -rss_limit_mb=2048 -timeout=10
```

Run a short smoke test across all targets:
```bash
./scripts/fuzz_smoke_host_gate.sh
```

### Reproducing Crashes
When libFuzzer finds a crash or hang, it saves the input in `fuzz/artifacts/<target>/crash-<hash>`.
Minimize the reproducer:
```bash
cargo +nightly fuzz tmin <target> fuzz/artifacts/<target>/crash-<hash>
```

Run the target against the reproducer:
```bash
cargo +nightly fuzz run <target> fuzz/artifacts/<target>/minimized-<hash>
```

## Adding Fuzz Targets for Workstream PRs
For parsers introduced in open feature branches (such as `sex-torrent` in PR #236, `sex-ebook` and `sex-xml` in PR #230, and `gridcraft-engine` in PR #219), once merged into `master`, add the crate dependency to `fuzz/Cargo.toml` and create corresponding `fuzz/fuzz_targets/fuzz_<name>.rs` targets following the existing patterns.
