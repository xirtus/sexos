# Wave 9, Lane 9 — 236 MiB `SharedFontPool` Diet & Final `sexnet` Monolith Elimination

- **Branch**: `next-wave/w9-l9-fontdiet-sexnet` (from `41b60055f`)
- **Exclusive write scope**: `crates/sex-font/`, `servers/sexnet/`, `docs/handoff/ledger/2026-12-02-w9-l9-fontdiet-sexnet.md`
- **Status**: COMPLETE

---

## 1. 236.45 MiB Font Deduplication Feature (`crates/sex-font/`)

### Changes
- **`crates/sex-font/Cargo.toml`**:
  - Added `default = ["bundled-fonts"]` and `bundled-fonts = []` feature flag so all existing callers continue working 100% unchanged.
  - Configured `required-features = ["bundled-fonts"]` on bundled-font integration tests (`fallback`, `render`, `styles`) and examples (`captions`, `cells`, `fallback_strip`, `text_quality`, `ui_labels`).
- **`crates/sex-font/src/lib.rs`**:
  - Added `pub const HAS_BUNDLED_FONTS: bool = cfg!(feature = "bundled-fonts");`.
  - Feature-gated all 16 Geist & JetBrains Mono `include_bytes!` statics plus `geist()` and `geist_weight()` behind `#[cfg(feature = "bundled-fonts")]`.
- **`crates/sex-font/src/fallback.rs`**:
  - Feature-gated all 9 Noto & emoji `include_bytes!` statics plus `ColorEmoji::embedded()`, `Fallback::embedded()`, and `Fallback::embedded_into()` behind `#[cfg(feature = "bundled-fonts")]`.
  - Added `Fallback::from_slices(...)` (always available, including `--no-default-features`) so `shared-pool-only` callers can construct `Fallback<'a>` directly from zero-copy `SharedFontPool` slices.
- **`crates/sex-font/src/pool_client.rs`**:
  - Added ergonomic `shared-pool-only` lookup methods on `FontPoolClient<'a>`: `resolve_pool_only`, `resolve_by_hash_pool_only`, `resolve_verified_pool_only`, `resolve_best_pool_only`, and `resolve_font_pool_only`.
  - Added unconditional unit tests (`shared_pool_only_resolution_works_without_bundled_fonts`, `shared_pool_only_rejects_corrupted_payload_and_tampered_header`) that run under both default and `--no-default-features` builds.
- **`crates/sex-font/src/shared_pool.rs` & `crates/sex-font/src/inspect.rs`**:
  - Gated bundled-font-dependent unit tests behind `#[cfg(feature = "bundled-fonts")]` so `--no-default-features` and `--no-default-features --features inspect` build and pass with 0 warnings.

### Verification
- `cargo test -p sex-font` (default / `bundled-fonts`): **39 passed, 0 failed, 0 warnings** (25 unit + 3 fallback + 5 render + 6 styles).
- `cargo test -p sex-font --no-default-features` (`shared-pool-only`, all 25 static `include_bytes!` font blobs omitted): **19 passed, 0 failed, 0 warnings**.
- `cargo test -p sex-font --no-default-features --features inspect`: **19 passed, 0 failed, 0 warnings**.
- `cargo test -p sex-font --features inspect`: **44 passed, 0 failed, 0 warnings**.

---

## 2. Final `>5,000`-Line Server Monolith Elimination (`servers/sexnet/`)

### Extraction Summary
Extracted the 4,293-line boot-time `SEXNET_PROOF_PROFILE_ENABLED` diagnostic/self-test block (which contains zero timed-wait syscalls and is completely separate from the live service loop) into three cohesive modules with **zero behavior change**:

| File | Before | After | Role |
|---|---:|---:|---|
| `servers/sexnet/src/main.rs` | 5,891 | **1,598** | Live service loop, PDX/IPC dispatch, source custody, timed-wait authority (unchanged) |
| `servers/sexnet/src/diag_proof.rs` | — | **1,736** | NIC BAR map, register audit, E1000E reset, permanent RX/TX rings, ARP cache, L2 reuse |
| `servers/sexnet/src/tcp_proof.rs` | — | **1,538** | Phase G TCP SYN build/TX, IPv4/ICMP/UDP/TCP SYN-ACK RX poll, retry poll |
| `servers/sexnet/src/http_proof.rs` | — | **1,079** | Phases H/J/L/M TCP payload guard, PSH+ACK HTTP GET, DNS source3, Phase M multi-fetch |

### New `self_wait_pins.py` SHA-256 Pin (for Coordinator Integration)
- **Old SHA-256**: `5fe557b29fd830b62c24673735fb7baa9c0b64519048b5cb0c131ce6b01d13b4`
- **New SHA-256**: `8be98c8e560cce03db0eccb919b05ba194a1d0e17c04adbd78dbba582a997125`
- **Pin entry to append to `scripts/self_wait_pins.py`**:
  ```python
  ('timed', 'servers/sexnet/src/main.rs', '8be98c8e560cce03db0eccb919b05ba194a1d0e17c04adbd78dbba582a997125'),  # Wave 9 L9: extract boot proof profile into diag_proof/tcp_proof/http_proof; timed-wait semantics unchanged, 2026-12-02
  ```

### Verification
- `wc -l servers/sexnet/src/main.rs`: **1,598** (`< 4,400` target satisfied; -72.9%).
- `cargo check --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -p sexnet`: **PASS**.
- `SEXOS_SEXNET_PROOF_PROFILE=1 cargo check --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -p sexnet`: **PASS**.
- `bash scripts/sexnet_jobs_host_gate.sh`: **PASS**.
- `python3 scripts/check_network_request_owner.py`: **PASS**.
- `python3 scripts/tests/test_restricted_helper_net.py`: **PASS**.
- `python3 scripts/tests/test_service_recovery_matrix.py`: **PASS**.
