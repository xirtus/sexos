# Lane 10 Ledger — Fuzzing, Automated x17 Proof & Repo Hygiene

- **Branch**: `next-wave/l10-fuzz-ota-hygiene` (branched from `origin/master` @ `236e25a3a`)
- **Date**: 2026-12-02
- **Scope**: `fuzz/`, `scripts/`, `servers/sexstore-gui/`, `.github/workflows/assurance.yml`, `docs/handoff/ledger/2026-12-02-l10-fuzz-ota-hygiene.md`

## Summary of Changes

### 1. Network & Air-Facing Parser Fuzzing (`fuzz/` + `.github/workflows/assurance.yml`)
- Added 11 `cargo-fuzz` targets in `fuzz/fuzz_targets/` and registered them in `fuzz/Cargo.toml`:
  - `fuzz_tls` (`crates/sex-tls` with `open-web` feature: unbuffered TLS 1.2/1.3 client state machine)
  - `fuzz_dtls` (`crates/sex-dtls`: DTLS 1.2 client/server datagram handler, SDP fingerprint parser)
  - `crates/sex-srtp` -> `fuzz_srtp` (RTP header length, SRTP/SRTCP protect/unprotect across all 3 profiles, replay window)
  - `fuzz_rtp` (`crates/sex-rtp`: RTP packet parse/write, compound RTCP, BWE feedback, VP8/VP9/H.264/Opus descriptors & depacketizers, jitter buffer)
  - `fuzz_sdp` (`crates/sex-sdp`: JSEP SDP parser/serializer, typed attributes, trickle ICE candidate lines)
  - `fuzz_ice` (`crates/sex-ice`: STUN decode/integrity/fingerprint/ChannelData, TCP/TLS Framer, ICE Agent UDP + trickle, TURN client)
  - `fuzz_wg` (`crates/sex-wg`: WireGuard Noise_IKpsk2 responder/initiator `receive`, cookie reply, timers, BLAKE2s)
  - `fuzz_ssh` (`crates/sex-ssh`: SSH client banner/binary packet/KEX state machine, `wire::Reader`, host key verification, OpenSSH Ed25519/base64 parser)
  - `fuzz_dav` (`crates/sex-dav`: XML parser, WebDAV/CalDAV/CardDAV multistatus & color parsers, UID extraction, account/URL helpers)
  - `fuzz_wifi_protocol` (`crates/sex-wifi`: 802.11 beacon/RSN/IE/auth/assoc/BA parsers, EAPOL-Key 4-way supplicant, WPA3-SAE commit/confirm, CCMP decrypt, Intel ucode/PNVM TLV parser)
  - `fuzz_bt_profiles` (`crates/sex-bt`: classic/audio profiles not covered by `fuzz_bt_gatt` — A2DP, AVDTP, AVRCP/AVCTP, SDP Data Elements, RFCOMM, HFP AG AT commands, HIDP, bond store decoder)
- Added minimal valid seed corpora for all 11 targets under `fuzz/seeds/<target>/`.
- Committed `fuzz/Cargo.lock` with `filetime` pinned to `0.2.29` (matching the root workspace lockfile for `nightly-2026-07-22` compatibility) and added `[workspace.package] license = "GPL-3.0-only"` in `fuzz/Cargo.toml`.
- Wired a dedicated `network-parser-fuzz` job into `.github/workflows/assurance.yml` that runs `cargo check --locked` on all 11 targets and executes time-capped `cargo fuzz run` (15s/target on PR/push, 120s/target on nightly/dispatch) with crash artifact upload.

### 2. Automated x17 Bare-Metal Proof Checklist (`scripts/x17_tether_proof.py`)
- Added `scripts/x17_tether_proof.py`: single-command post-OTA verification runner that parses tether session logs (`tether-logs/current.log` or explicit path / stdin) and validates 9 required checks:
  1. `boot` (kernel/display/IOMMU/VMD markers)
  2. `wifi` (Intel Wi-Fi firmware, link, IP/DHCP)
  3. `trackpad` (I2C/HID precision touchpad discovery & readiness)
  4. `audio_out` (HDA codec & output route)
  5. `mic` (HDA microphone / capture pin)
  6. `nvme` (NVMe drive, namespace, MSI-X)
  7. `spindle` (Spindle status/autoconf/tether & `remote>` command echoes)
  8. `loom` (Loom file manager `files.app.*` & mounted media)
  9. `no_crashes` (zero panics, crash records, service restarts, or fatal app markers)
- Emits structured JSON (`schema_version: 1`) and Markdown receipts (`--format`, `--json-out`, `--md-out`, `--out-dir`).
- Added unit test suite `scripts/tests/test_x17_tether_proof.py` (6 tests covering passing x17 sessions, subsystem failures, kernel panic detection, incomplete logs + `--allow-unknown`, CLI receipt generation, and missing log exit code).

### 3. Dead Stub & Repo Hygiene
- Verified `servers/sexstore-gui/` had zero code/workspace/build-spec/CI references (per `docs/handoff/STUB_SERVER_KILL_LIST_V1.md`) and removed it cleanly (`git rm -r servers/sexstore-gui`).
- Confirmed stray root directories (`Let's craft the content.docs`, `Now produce the SEARCH`, `Please provide the specific change you'd like to make to \`docs`) are already absent on `origin/master` @ `236e25a3a`.

## Verification
- `cargo check --locked --bin fuzz_tls --bin fuzz_dtls --bin fuzz_srtp --bin fuzz_rtp --bin fuzz_sdp --bin fuzz_ice --bin fuzz_wg --bin fuzz_ssh --bin fuzz_dav --bin fuzz_wifi_protocol --bin fuzz_bt_profiles` in `fuzz/` — **PASS**
- `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest -v scripts/tests/test_x17_tether_proof.py` — **6/6 PASS**
- YAML syntax validation of `.github/workflows/assurance.yml` — **PASS**
