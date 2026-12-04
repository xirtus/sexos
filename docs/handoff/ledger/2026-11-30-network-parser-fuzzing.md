# 2026-11-30 — Network-facing parser fuzzing

## Summary
Added 11 `cargo-fuzz` targets and 55 protocol-valid seed corpus files covering every previously uncovered network-facing parser crate in `crates/`, and wired them into the nightly/PR assurance workflow (`.github/workflows/assurance.yml`) and the host smoke gate (`scripts/fuzz_smoke_host_gate.sh`).

## New Fuzz Targets & Seed Corpora
| Target | Crate | Seed Count | Coverage Scope |
|---|---|---:|---|
| `fuzz_tls` | `crates/sex-tls` | 5 | Controlled lab `embedded-tls` TLS 1.3 and `open-web` (`rustls`) TLS 1.2/1.3 records, handshakes, and certificate verification |
| `fuzz_dtls` | `crates/sex-dtls` | 5 | DTLS 1.2 client/server state machines (with and without `HelloVerifyRequest`), record/fragment parsing, P-256 public key & SDP fingerprint parsing |
| `fuzz_srtp` | `crates/sex-srtp` | 5 | SRTP/SRTCP header parsing, AES-128-CM HMAC-SHA1-80/32 and AEAD-AES-128-GCM protect/unprotect round-trips, ROC estimation, 64-packet replay window |
| `fuzz_rtp` | `crates/sex-rtp` | 6 | RTP packet & header extensions, compound RTCP (SR/RR/SDES/BYE/NACK/PLI/FIR/REMB/TWCC), Opus/VP8/VP9/H.264 depacketizers, jitter buffer, BWE |
| `fuzz_sdp` | `crates/sex-sdp` | 4 | WebRTC JSEP SDP session/media parser, typed attributes, candidate lines, and serialization round-trip |
| `fuzz_ice` | `crates/sex-ice` | 5 | STUN message decoder, HMAC integrity & CRC32 fingerprint checks, TURN ChannelData & TCP framer, TURN client, ICE agent UDP/stream state machines |
| `fuzz_wg` | `crates/sex-wg` | 4 | WireGuard (`Noise_IKpsk2`) initiation, response, cookie reply, and encrypted transport data handling |
| `fuzz_ssh` | `crates/sex-ssh` | 5 | Wire reader, OpenSSH Ed25519 key & host-key signature verification (Ed25519/ECDSA-P256/RSA), version banner, binary packet framing, KEX/auth client state machine |
| `fuzz_dav` | `crates/sex-dav` | 5 | WebDAV/CalDAV/CardDAV XML parser, 207 multistatus responses, color/URL/UID/account parsers, discovery and sync engine |
| `fuzz_wifi_eapol_sae` | `crates/sex-wifi` | 5 | WPA2/WPA3 EAPOL-Key 4-way/group supplicant, WPA3 SAE commit/confirm, RSNA extraction, 802.11 management/RSN/CCMP frame parsers |
| `fuzz_bt_hci_l2cap` | `crates/sex-bt` | 6 | HCI command/event/ACL framing, L2CAP fragmentation/reassembly/signaling/channels, and L2CAP-carried SDP, RFCOMM, AVDTP, AVRCP, HFP, HID/HIDP, and SBC parsers |

## CI & Tooling
- Added `net-parser-fuzz` job to `.github/workflows/assurance.yml` running all 11 targets under `cargo fuzz run` (`-max_total_time=60` on nightly/dispatch, `-max_total_time=5` on PR, `-rss_limit_mb=2048 -timeout=10`), preserving crash artifacts for 30 days.
- Updated `scripts/fuzz_smoke_host_gate.sh` and `fuzz/README.md` with all 11 new targets.
- Pinned `filetime = "=0.2.29"` in `fuzz/Cargo.toml` so `fuzz/` resolves cleanly on the repository's pinned `nightly-2026-07-22` toolchain.

## Verification
- `cargo check --manifest-path fuzz/Cargo.toml` — PASS (0 errors, 0 warnings in new targets).
- Bounded `cargo fuzz run` smoke test (`-runs=64 -rss_limit_mb=2048 -timeout=10`, seeded from `fuzz/seeds/<target>`) on all 11 targets — all 11 PASS, 0 crashes/panics discovered.
