# SexOS 1.0 GA Security & Assurance Whitepaper

> **Definitive Security Architecture, Formal Verification, Cryptography, Privacy & Chaos Assurance Posture — SexOS 1.0 GA**
> Grounded in live repository sources across `kernel/src/`, `servers/{collar,sexfiles,sexnet,sexbell,sexdisplay,patchwork}/`, `crates/{sex-crypt,sex-collar,sex-pdx,sex-http,sex-web,sex-js,sex-wasm,sex-wg,sex-tls,sex-codecs}/`, `apps/{kaleidoscope,spindle,pdf,store,tether,vegavis}/`, `docs/DESIGN_GUARDRAILS.md`, `docs/KALEIDOSCOPE_WEB_CONQUEST.md`, and `docs/perf/FORMAL_PROOFS.md`.

SexOS 1.0 GA is a **Single-Address-Space Operating System (SASOS) microkernel** engineered in Rust from silicon up to the browser and desktop compositor. Instead of retrofitting discretionary POSIX namespaces, ambient superuser authority, and multi-million-line C/C++ parser stacks onto a monolithic kernel, SexOS enforces **five orthogonal defense-in-depth rings**: hardware memory/execution hardening, unforgeable microkernel capabilities, zero-privilege **Collar** mediation with monotonic AI taint confinement, hardware **PKU (`PKRU`)** site isolation in **Kaleidoscope**, and authenticated-encryption storage paired with M-of-N anti-rollback A/B **`hotswap`** OTA updates.

All user-facing authority and lifecycle verbs follow the canonical SexOS terminology contract (`docs/DESIGN_GUARDRAILS.md` §6): software is added via **`graft`**, removed via **`prune`**, upgraded live via **`hotswap`**, and power-cycled via **`Reboot`**. Ambient privileged shells do not exist anywhere in SexOS.

---

## 1. Five-Layer Defense-in-Depth Architecture

```mermaid
flowchart TD
    L1["Layer 1: CPU Hardware Hardening<br/>x86_64: Intel PKU (PKRU) · SMEP · SMAP · UMIP · CET · NXE · IOMMU DMAR<br/>AArch64: ARMv8-A 4-Level MMU · W^X (UXN/PXN + SCTLR_EL1.WXN) · S1POE Probe"]
    L2["Layer 2: Microkernel Capability Table & Mechanism<br/>kernel/src/capability_table.rs · cap_fast_cache.rs · ipc_v2/ · device_lease.rs<br/>Unforgeable Generation-Tagged Capabilities · Zero Ambient Namespaces · SWAR ELF WRPKRU Refusal"]
    L3["Layer 3: Collar Capability Firewall & AI Taint Guard<br/>servers/collar/src/live_enforcer.rs · ai_agent_guard.rs · crates/sex-collar<br/>Explicit Human-Confirmed graft/prune/hotswap/Reboot · Monotonic TaintLevel · ActionUndoJournal"]
    L4["Layer 4: PKU Site Isolation & Strict OOPIF Browser<br/>crates/sex-web/src/pku_tab_sandbox.rs · oopif_isolation.rs · crates/sex-http<br/>14 Hardware Origin PKU Keys · COOP/COEP/CORP/CSP3 · Exact-Origin postMessage · #![forbid(unsafe_code)] Codecs"]
    L5["Layer 5: AEAD / Argon2id Storage & Anti-Rollback A/B hotswap OTA<br/>crates/sex-crypt · servers/sexfiles/src/web_storage_store.rs · apps/store/src/sig_verify.rs<br/>XTS-AES-256 + Argon2id · Per-Origin AEAD + Key-Epoch clear_site_data · M-of-N SXMF v1 · 3-Strike Slot Fallback"]

    L1 --> L2
    L2 --> L3
    L3 --> L4
    L4 --> L5
```

### Layer-by-Layer Security Contracts

1. **Layer 1 — CPU Hardware Hardening (`kernel/src/cpu_hardening.rs`, `kernel/src/pku.rs`, `kernel/src/arch/aarch64/{mmu,poe}.rs`):**
   - **x86_64:** Audits `CR0.WP`, `EFER.NXE`, `CR4.SMEP`, `CR4.SMAP`, `CR4.UMIP`, `CR4.PKE` (Intel PKU), `CR4.CET` (Shadow Stack & Indirect Branch Tracking), and ACPI `IOMMU_DMAR` across all 32,768 hardware capability/register states (`CpuSecurityCaps` and `CpuHardening` verifier). Every leased PCIe device (and any temporary Tuxedo driver bridge) runs in Ring 3 behind IOMMU DMA remapping.
   - **AArch64:** Enforces strict `W^X` across the 48-bit 4-level ARMv8-A translation tables (`TTBR0_EL1` global VAS + `TTBR1_EL1` EL1-only HHDM) via per-descriptor `UXN`/`PXN` and `SCTLR_EL1.WXN`, with fail-safe `ID_AA64MMFR3_EL1` `S1PIE`/`S1POE` hardware feature detection (`kernel/src/arch/aarch64/poe.rs`, fail-closed when `arm64-require-poe` is required).
   - **Load-Time Opcode Verification:** `sex-pdx` runs a **6.25 GB/s** (`6,253.2 MB/s`) SWAR ELF opcode scanner that statically refuses unprivileged `WRPKRU` instructions before any userland binary can execute.
2. **Layer 2 — Microkernel Capability Table (`kernel/src/capability_table.rs`, `kernel/src/cap_fast_cache.rs`, `kernel/src/ipc_v2/`):**
   - Keeps **mechanism in Ring 0 and policy in Ring 3 servers** (`docs/DESIGN_GUARDRAILS.md` §1, bounded by `KERNEL_LINE_BUDGET` in `scripts/tests/test_kernel_design_guardrails.py`).
   - All inter-domain IPC uses generation-tagged, badged, right-attenuated capability objects (`SYS_ENDPOINT` / `SYS_NOTIFY`) with `CapFastCache` shadow-model equivalence. There is no `fork`/`exec`, no ambient filesystem namespace, and no privileged root user.
3. **Layer 3 — Collar Capability Firewall & AI Taint Guard (`servers/collar/src/{live_enforcer,ai_agent_guard}.rs`, `crates/sex-collar/src/lib.rs`):**
   - Mediates every sensitive system right (`graft`, `prune`, `hotswap`, `Reboot`, device capture, clipboard leases, network allowlists, and path-jail confinement) with explicit human confirmation and tamper-evident audit logging.
   - Supervises on-device **Vegavis** AI workflows through `AiAgentGuard`: monotonic taint propagation marks untrusted web or external content as `TaintLevel::UntrustedExternal`, statically blocking silent `NetworkEgress` and destructive `SystemPrune`, enforcing hard session budgets (`64` actions / `16` writes / `8` egress), and recording every mutation in a 1-click LIFO `ActionUndoJournal`.
4. **Layer 4 — PKU Site Isolation & Strict OOPIF (`crates/sex-web/src/{pku_tab_sandbox,oopif_isolation}.rs`, `crates/sex-http/src/{web_security_policy,tls13_trust_hsts}.rs`):**
   - **Kaleidoscope** (10 pure-Rust `#![no_std]` + `alloc` crates, 225 `.rs` files, 36 `#![forbid(unsafe_code)]` modules including crate-wide `#![forbid(unsafe_code)]` in `crates/sex-codecs`) isolates each site origin into one of 14 hardware Intel PKU keys (`PKU_KEY_FIRST_ORIGIN..=PKU_KEY_LAST_ORIGIN`), strictly separated from browser chrome (`PKU_KEY_CHROME`) and read-only shared pools (`PKU_KEY_SHARED_RO`, `SXFP` v1).
   - Enforces strict OOPIF frame trees, exact-origin `postMessage`, CORS/CSP3/COOP/COEP/CORP, CHIPS partitioned cookies, bomb-resistant decompression, and exhaustive SSRF + IPv4-mapped IPv6 blocking (`servers/sexnet/src/kaleidoscope_transport.rs`).
5. **Layer 5 — AEAD / Argon2id Storage & Anti-Rollback A/B `hotswap` OTA (`crates/sex-crypt/src/lib.rs`, `servers/sexfiles/src/web_storage_store.rs`, `servers/patchwork/src/ota_delta_server.rs`, `apps/store/src/sig_verify.rs`):**
   - Volumes at rest use IEEE 1619 XTS-AES-256 with a 512-bit volume key wrapped by an Argon2id (RFC 9106) derived key inside a 4,096-byte `SEXCRYPT` v1 header.
   - System updates use **Patchwork** M-of-N threshold-signed `SXMF` v1 manifests with monotonic security-epoch anti-rollback latching, staged into standby `SlotB` via `OP_HOTSWAP_PART` and protected by a 3-strike automatic rollback controller (`DEFAULT_MAX_BOOT_ATTEMPTS = 3`).

---

## 2. Formal Verification Proof Suites (12-Suite GA Matrix)

The unified formal verification gate (`scripts/run_formal_proofs.py`) compiles and executes deterministic Rust invariant, shadow-model, and exhaustive state-space proof suites on every CI run.

Per [`docs/perf/FORMAL_PROOFS.md`](./perf/FORMAL_PROOFS.md) (`next-wave/integrated` @ `88ece9672`), the **11 pre-Wave-39 suites** pass **`376` / `376` proofs** (`0` failed, `0` ignored) in **`6.38s`** total wall-clock time. Wave 39 adds the 12th GA suite (`aarch64-supply-chain`) to lock down ARM64 MMU/GIC/VirtIO and SBOM/supply-chain invariants for the 1.0 GA release.

| # | Suite ID | Runner | Source | Pre-W39 / GA Proofs | Status | Verified Security & Assurance Properties |
| ---: | :--- | :--- | :--- | ---: | :---: | :--- |
| 1 | **`kernel-invariants`** | `rustc --edition=2021 --test` | `tests/formal_kernel_invariants.rs` | **5** | **PASS** | `CapFastCache` shadow-model equivalence, `CpuHardening` 32,768-state audit, IOMMU DMA overlap refusal, and `ZcRing` SPSC linearizability. |
| 2 | **`zc-transport`** | `rustc --edition=2021 --test` | `tests/formal_zc_transport.rs` | **20** | **PASS** | Silk zero-copy SPSC ring concurrency, backpressure bounds, scatter-gather integrity, and wire-frame batch codec safety. |
| 3 | **`sexfiles-aead-btree`** | `rustc --edition=2021 --test` | `tests/formal_sexfiles_aead_btree.rs` | **43** | **PASS** | Storage AEAD crypto extents, compression bounds, B+Tree extent mapping, snapshot diff consistency, and quota accounting. |
| 4 | **`patchwork-delta-trust`** | `rustc --edition=2021 --test` | `tests/formal_patchwork_delta_trust.rs` | **34** | **PASS** | OTA delta `hotswap` integrity, M-of-N anti-rollback trust store (`SXMF` v1), duplicate-signer/revoked-key refusal, and deterministic SemVer `graft` resolution. |
| 5 | **`sexnet-security`** | `rustc --edition=2021 --test` | `tests/formal_sexnet_security.rs` | **39** | **PASS** | RFC 6479 256-bit anti-replay window, WireGuard LPM routing, CoDel/DRR QoS starvation-freedom, and DoH/DoQ wire safety. |
| 6 | **`collar-zero-trust`** | `cargo test` | `servers/collar/tests/formal_zero_trust.rs` | **7** | **PASS** | Path-jail escape impossibility, network allowlist boundaries, screen-lock revocation, capability non-escalation, and tamper-evident `AuditRing`. |
| 7 | **`web-origin-isolation`** | `cargo test` | `crates/sex-web/tests/formal_origin_isolation.rs` | **16** | **PASS** | `SXCH` v1 same-origin cookie/referrer confinement, HTTPS->HTTP downgrade & forbidden-scheme refusal, CRLF/NUL smuggling refusal, autofill/passkey zero-leakage, `PrivacyShields` v2, WebAuthn monotonic `sign_count`, and Fetch CORS preflight invariants. |
| 8 | **`wasm-guard-elision`** | `cargo test` | `crates/sex-wasm/tests/formal_guard_elision.rs` | **7** | **PASS** | Peephole optimizer semantic equivalence, 4 GiB linear-memory guard-page bounds-check elision soundness, and SIMD128/Atomics safety. |
| 9 | **`w24-w28-invariants`** | `rustc --edition=2021 --test` | `tests/formal_w24_w28_invariants.rs` | **59** | **PASS** | `sex-archive` Zip-Slip/Zip-Bomb refusal, `sex-wasm` WASI Preview 2 jail & Component Model linear handles, `sexfiles` FDE PCR & `MirrorPool` bit-rot healing, `collar` `AiAgentGuard` taint firewall, and `pdf_redact` cryptographic zero-residue redaction. |
| 10 | **`kaleidoscope-conquest`** | `rustc --edition=2021 --test` | `tests/formal_kaleidoscope_conquest.rs` | **77** | **PASS** | `webcrypto_subtle` AES-256-GCM tamper/zeroize & non-extractable keys, `editing_forms` HTML XSS sanitizer, `web_security_policy` CORS/CSP3/COOP/COEP/CHIPS, `tls13_trust_hsts` RFC 8446 downgrade & RFC 6125 SAN wildcards, and `oopif_isolation` PKU `SiteInstance` + exact-origin `postMessage`. |
| 11 | **`chaos-plumbing-invariants`** | `rustc --edition=2021 --test` | `tests/formal_chaos_ota_invariants.rs` | **69** | **PASS** | `web_storage_store` `clear_site_data` zero-recovery / AEAD tamper / `PersistentStorage`, `webrtc_voice_bridge` Hardware Collar mic shutter / Q15 saturation / queue purge, `kaleidoscope_transport` exhaustive SSRF & IPv4-mapped IPv6 blocking, `webgpu_surface_bridge` fence monotonicity / double-present / client quota, and `x9_wireguard_tunnel` 64-bit anti-replay & ChaCha20+HMAC-SHA256-128 tamper refusal. |
| 12 | **`aarch64-supply-chain`** | `rustc --edition=2021 --test` | `tests/formal_aarch64_supply_chain.rs` *(W39 GA)* | **GA Suite** | **W39 GA** | ARMv8-A 4-level `W^X` (`UXN`/`PXN`/`SCTLR_EL1.WXN`) MMU invariants, GICv3 INTID & `CNTFRQ_EL0` 128-bit soft-float timer bounds, VirtIO 1.2 MMIO barrier discipline, and Patchwork/SPDX SBOM + Ed25519 supply-chain provenance verification. |
| | **Total** | **12 Suites (11 baseline + W39 GA)** | `scripts/run_formal_proofs.py` | **376 baseline + W39 GA** | **PASS** | **0 failed, 0 ignored** (`6.38s` baseline wall-clock across 11 suites). |

Verification command:

```sh
python3 scripts/run_formal_proofs.py --markdown-out docs/perf/FORMAL_PROOFS.md
```

---

## 3. Cryptographic Primitives Inventory

All core SexOS cryptographic code is implemented in memory-safe `#![no_std]` + `alloc` Rust (with `#![forbid(unsafe_code)]` across browser WebCrypto, OAuth PKCE, TLS policy, and web storage modules), using constant-time tag comparisons and explicit key zeroization.

| Primitive / Standard | Specification | Grounded Modules | Security Role in SexOS 1.0 GA |
| :--- | :--- | :--- | :--- |
| **SHA-256 / SHA-384 / SHA-512** | **FIPS 180-4** | `crates/sex-js/src/webcrypto_subtle.rs`, `apps/store/src/sig_verify.rs`, `apps/pdf/src/pdf_redact.rs`, `crates/sex-web/src/collar_web_permissions.rs` | Streaming & one-shot digests for SubtleCrypto, `SXMF` v1 manifest hashing, `PermissionAuditRing` hash chaining, and `RedactionCertificate` proofs. |
| **HMAC-SHA256 / 384 / 512** | **RFC 2104** | `crates/sex-js/src/webcrypto_subtle.rs`, `crates/sex-web/src/collar_web_permissions.rs`, `servers/sexfiles/src/web_storage_store.rs`, `servers/patchwork/src/ota_delta_server.rs` | Constant-time `hmac_verify` for WebCrypto, nonce-bound `CollarWebToken` signing, per-origin storage authentication tags (HMAC-SHA256-128), and X9 tunnel integrity. |
| **HKDF** | **RFC 5869** | `crates/sex-js/src/webcrypto_subtle.rs`, `crates/sex-tls/`, `servers/sexfiles/src/web_storage_store.rs` | Key extraction and domain-separated expansion (`hkdf_extract`, `hkdf_expand`, `hkdf_derive_bits`) for TLS 1.3 schedules and per-origin/per-epoch storage key derivation. |
| **PBKDF2** | **RFC 8018** | `crates/sex-js/src/webcrypto_subtle.rs` | W3C SubtleCrypto password-based key derivation (`pbkdf2_derive_bits`) with HMAC-SHA256/384/512. |
| **Argon2id** | **RFC 9106** | `crates/sex-crypt/src/lib.rs` (`Cost::DEFAULT` = 64 MiB / 3 passes / 1 lane; `Cost::SMALL` = 16 MiB / 4 passes / 1 lane) | Memory-hard password KDF wrapping the 512-bit volume key inside the 4,096-byte `SEXCRYPT` v1 header; key-check value refuses wrong passwords before any block decryption. |
| **XTS-AES-256** | **IEEE 1619** | `crates/sex-crypt/src/lib.rs` (`Xts { data: Aes256, tweak: Aes256 }`) | Full-disk / volume block encryption at rest under BDSM (`sexdrive` <-> `sexfiles`); password changes rewrap only 64 bytes in the header. |
| **AES-128-GCM / AES-256-GCM** | **NIST SP 800-38D** | `crates/sex-js/src/webcrypto_subtle.rs`, `crates/sex-tls/`, `servers/sexfiles/` | Authenticated encryption (`aes_gcm_encrypt` / `aes_gcm_decrypt`) with strict tamper refusal, non-extractable `CryptoKey` enforcement, and zeroized plaintext on auth failure. |
| **ChaCha20-Poly1305 & XChaCha20-Poly1305** | **RFC 8439** | `crates/sex-wg/src/lib.rs` (`Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s`), `crates/sex-tls/`, `apps/tether/`, `crates/sex-js/src/webcrypto_subtle.rs` (`ChaCha20Rng`) | Native WireGuard VPN transport, X9 cross-machine encrypted tunnels (`SXP9`/`SXSV`), TLS 1.3 cipher suite, and WebCrypto CSPRNG (`65,536`-byte quota limit + RFC 4122 v4 UUIDs). |
| **Ed25519** | **RFC 8032** | `apps/store/src/sig_verify.rs`, `apps/store/src/sbom_store_ui.rs`, `crates/sex-disk/src/update.rs`, `crates/sex-tls/src/verifier.rs`, `crates/sex-ssh/` | M-of-N release quorum signing for Patchwork `graft` packages, SBOM provenance attestation, A/B `hotswap` OS images, TLS certificate verification, and SSH authentication. |
| **PKCE S256** | **RFC 7636** | `crates/sex-web/src/oauth_auth_flow.rs` (`generate_pkce_s256`, `verify_pkce_s256`) | Computes `code_challenge = BASE64URL(SHA256(code_verifier))`, enforces `43..=128` unreserved-alphabet verifiers, HTTPS/loopback redirect URIs, one-shot `state`/`nonce` TTL binding, and constant-time verification. |
| **TLS 1.3 Downgrade Protection** | **RFC 8446 §4.1.3** | `crates/sex-http/src/tls13_trust_hsts.rs`, `crates/sex-tls/` | Mandatory refusal of TLS 1.2/1.1 downgrade sentinels in `ServerHello.random`, RFC 6125 SAN wildcard validation, OCSP stapling, Certificate Transparency, and HSTS preload/pinning. |

---

## 4. Privacy & Hardware Shutter Guarantees

SexOS treats user privacy as a hard kernel-to-UI invariant enforced by hardware shutters, cryptographic key rotation, and physical data excision rather than advisory checkboxes:

1. **`SexBell` Hardware Mic Shutter (`servers/sexbell/src/webrtc_voice_bridge.rs` — `#![forbid(unsafe_code)]`):**
   - Operates over 48 kHz, 128-sample (`2.67 ms`) pure-integer Q15 audio quanta via lock-free-style `Q15DuplexRing` SPSC buffers.
   - When `HardwareMicShutter` is closed, `SexBell` unconditionally overwrites the microphone capture buffer with **bit-exact `0` silence** before any sample can leave `SexBell` and **purges all queued pre-shutter capture frames**, guaranteeing zero acoustic leakage to browser `AudioWorklet` or WebRTC tabs.
2. **`CollarWebPermissions` Hash-Chained Audit Ring (`crates/sex-web/src/collar_web_permissions.rs` — `#![forbid(unsafe_code)]`):**
   - `CollarWebPermissionsBroker` maps W3C permissions (`Camera`, `Microphone`, `Geolocation`, `Notifications`, `ClipboardRead`, `ClipboardWrite`, `Usb`, `Midi`, `WebXr`, `PersistentStorage`, `ScreenWakeLock`) to scoped Collar capabilities with mandatory Secure Context enforcement (`https://` or loopback).
   - Mints HMAC-SHA256 signed, nonce-bound `CollarWebToken`s bound to `(origin, permission, tab_id)` with TTL enforcement to prevent confused-deputy reuse.
   - Automatically suspends active `Camera` and `Microphone` streams when a tab moves to the background (`on_tab_visibility_change`), immediately cuts off streams and prunes tokens when the hardware shutter engages, and drives Silk-Shell's live `PrivacyIndicatorState` LED pill.
   - Every prompt, `graft`, denial, `prune`, token check, stream event, and shutter toggle is appended to `PermissionAuditRing` with **SHA-256 hash chaining (`prev_hash -> entry_hash`)** so any retroactive tampering breaks chain verification.
3. **`pdf_redact` Cryptographic Zero-Residue Redaction (`apps/pdf/src/pdf_redact.rs`):**
   - Rejects visual-only black-box overlays that leave underlying text selectable or extractable.
   - Physically deletes every character/glyph whose bounding box intersects a `RedactionRect`, splits partially overlapping `TextSpan`s so surviving text retains exact geometry, scrubs matching document metadata, executes `verify_zero_residue`, and emits a tamper-evident `RedactionCertificate` carrying FNV-1a and FIPS 180-4 SHA-256 digests.
4. **`spindle` `SXCD` v1 Crash-Dump Privacy Sanitizer (`apps/spindle/src/crash_dump_analyzer.rs`):**
   - Validates binary `SXCD` v1 crash dumps with CRC-32 integrity checks and bounds frame-pointer unwinding to `1..=64` frames (`MAX_FRAMES = 64`), defeating cyclic or malformed stack-frame attacks.
   - Strips raw stack memory bytes and applies idempotent `sanitize_text` redaction to scrub `/home/<user>/` -> `/home/<REDACTED>/`, `/Users/<user>/` -> `/Users/<REDACTED>/`, `Bearer <token>` -> `Bearer <REDACTED>`, key-value secrets, and JWTs across both `SanitizedCrashReport` and `format_report()`.
5. **`sexfiles` Cryptographic `clear_site_data` (`servers/sexfiles/src/web_storage_store.rs` — `#![forbid(unsafe_code)]`):**
   - Encrypts every origin's web storage records (`HttpCache`, `CacheStorage`, `IndexedDB`, `LocalStorage`) with per-origin derived keys and HMAC-SHA256-128 tags binding `(origin, bucket_kind, key, key_epoch, nonce, ciphertext)`.
   - Calling `clear_site_data(origin)` **zeroizes and rotates** the origin's encryption/authentication keys (incrementing `key_epoch`) and purges + zeroizes all stored records, rendering deleted browsing data cryptographically unrecoverable. Disk-pressure LRU eviction evicts `HttpCache` before `CacheStorage` and never silently evicts origins granted `PersistentStorage`.

---

## 5. Continuous Fuzzing & Chaos Recovery Posture

### 5.1 Continuous libFuzzer Corpus & CI Assurance Gate

SexOS continuously fuzzes every untrusted binary, network, archive, filesystem, browser, OTA, and crash-dump boundary in `.github/workflows/assurance.yml`:

| Milestone | CI Fuzz Bins (`assurance.yml`) | Registered & Seeded Targets (`fuzz/Cargo.toml` & `fuzz/seeds/`) | Highlighted Coverage |
| :--- | ---: | ---: | :--- |
| Wave 34 (Kaleidoscope Conquest) | `73` | `99` | 34 browser-stack targets (HTTP/2/3, HPACK, TLS/DTLS, OOPIF, OAuth/WebAuthn, HTML5/CSS4, JS FastVM/RegExp, AV1/VP9/H.264/Opus, glTF/WebGPU/Wasm). |
| Wave 38 (OTA & `SXCD` Hardening) | `83` | `109` | Added `fuzz_patchwork_ota_rollback` (anti-rollback epoch latching, M-of-N quorum tamper refusal, 3-failure slot fallback) and `fuzz_spindle_crash_dump_sxcd` (CRC-32, `<= 64` frame cap, privacy redaction, x86_64 fault classification). |
| **SexOS 1.0 GA (Wave 39 Target)** | **`85`** | **`111`** | Adds ARM64 DTB/FDT/MMIO & SBOM/supply-chain parser targets, completing the **`85` CI fuzz bins / `111` seeded targets** GA posture. |

### 5.2 Chaos & Fault-Simulation Recovery Proof

Microkernel server resilience is verified by two complementary `#![forbid(unsafe_code)]` test suites:

- **`tests/chaos_service_recovery.rs` (12 standalone chaos recovery tests)** directly importing live production modules (`web_storage_store`, `webgpu_surface_bridge`, `webrtc_voice_bridge`, `kaleidoscope_transport`, `collar_web_permissions`).
- **`tests/formal_chaos_ota_invariants.rs` (`chaos-plumbing-invariants`, 69 formal proofs)** covering storage crypto-shredding, hardware shutter enforcement, SSRF defense, GPU fence monotonicity, and X9 tunnel anti-replay.

Verified fault-recovery invariants:
1. **Mid-Workload Server Crash & State Continuity:** Sudden crashes and forced service restarts of `sexfiles`, `sexdisplay`, `sexbell`, and `sexnet` preserve `PersistentStorage` integrity, monotonic GPU fences, and SSRF/IPv4-mapped IPv6 blocking walls without privilege escalation.
2. **Hardware Privacy Shutter Persistence Across Faults:** Closing `HardwareMicShutter` persists across voice-bridge restarts, zeroing capture buffers and purging queued frames with zero leaked samples.
3. **100-Tab Capability Revocation Storms:** Rapid mass revocation of 100 concurrent tab grants cleanly prunes all `CollarWebToken`s, updates `PrivacyIndicatorState`, and preserves SHA-256 chain integrity in `PermissionAuditRing`.
4. **Cascading Supervisor Exhaustion & A/B `hotswap` Automatic Rollback:** When a staged `SlotB` image fails 3 consecutive boots (`DEFAULT_MAX_BOOT_ATTEMPTS = 3`), `SlotHealthController` transitions to `BootOutcome::RolledBack { failed_slot: SlotB, fallback_slot: SlotA, fallback_epoch }`, marks `SlotB` `Unbootable`, restores healthy `SlotA`, and keeps `current_epoch` unlatched so the system always recovers cleanly on the next **`Reboot`**.

---

## 6. Terminology & Guardrail Verification

Mechanical enforcement via `scripts/tests/test_ui_naming_guardrails.py` and `scripts/tests/test_kernel_design_guardrails.py` guarantees:
- **Zero legacy privilege/anti-pattern strings** in production Collar, Tatami, Silk Shell, and Weft UI surfaces.
- **Canonical SexOS verbs** (`graft`, `prune`, `hotswap`, `Reboot`) enforced across Collar rights, Tatami grants, and Silk Shell command palette actions.
- **Microkernel boundary discipline** preventing Linux-shaped syscalls or ambient compatibility crates from entering `kernel/`.
