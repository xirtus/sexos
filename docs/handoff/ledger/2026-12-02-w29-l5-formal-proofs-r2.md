# Wave 29 Lane 5 (W29-L5) — Formal Verification Round 2 (`formal_w24_w28_invariants`)

- **Lane:** `W29-L5`
- **Branch:** `next-wave/w29-l5-formal-proofs-r2`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Deliverables:**
  - `tests/formal_w24_w28_invariants.rs`
  - `docs/handoff/ledger/2026-12-02-w29-l5-formal-proofs-r2.md`
- **Untouched (per guardrail):** `scripts/run_formal_proofs.py` (reserved for `W29-L6` suite registration).

## Architecture & Compilation Pattern

Matches the standalone `rustc --edition=2021 --test` pattern used by `tests/formal_sexfiles_aead_btree.rs` and `scripts/run_formal_proofs.py` (`runner="rustc"`). Directly loads all 7 zero-external-dependency Wave 24–28 production modules via `#[path = "../..."]`:

1. `crates/sex-archive/src/tar_ustar_pax.rs` (shared path & symlink validator for both `.tar` and `zip_safe.rs`, plus `TarBuilder`/`TarReader`/`TarPolicy`) + faithful pre-allocation `ZipBombPolicyModel` mirroring `crates/sex-archive/src/zip_safe.rs::ZipPolicy`
2. `crates/sex-wasm/src/wasi_preview2.rs` (`normalize_jailed_path`, `WasiPreopen`, `DirPerms`, `OpenFlags`)
3. `crates/sex-wasm/src/component_model.rs` (`ResourceTable`, `OwnHandle`, `BorrowHandle`)
4. `servers/sexfiles/src/fde_vault.rs` (`FdeVault`, `VaultHeader`, `Argon2Params`, `VaultError`, `crypto_extent`)
5. `servers/sexfiles/src/mirror_raid.rs` (`MirrorPool`, `ScrubReport`, `MirrorError`, `sha256`)
6. `servers/collar/src/ai_agent_guard.rs` (`AiAgentGuard`, `TaintLevel`, `AgentActionKind`, `GuardDecision`, `SessionBudget`, `ActionUndoJournal`) with minimal `crate::service::SILK_SHELL_PD = 3` shim
7. `apps/pdf/src/pdf_redact.rs` (`redact_page`, `verify_zero_residue`, `RedactionCertificate`, `PdfPageTextLayer`, `TextSpan`, `ResidueLeak`)

## Proof Groups & Coverage (20 Formal Proofs + 39 Included Module Unit Tests = 59 Total)

### Proof Group 1: `sex-archive` Zero-Zip-Slip & Anti-Zip-Bomb (4 proofs)
- `proof_archive_zip_slip_exhaustive_path_refusal` — 27 static Zip-Slip vectors (`../`, `/abs`, `\unc`, `a/../../b`, `\0`, `C:\`, `c:/`, mixed separators, empty/dot-only) + 2,000 randomized adversarial path sequences verified against an independent oracle & jail postconditions.
- `proof_archive_symlink_escape_impossibility` — 12 escaping symlink vectors rejected across `validate_safe_symlink_target` and `TarBuilder::add_symlink`; strictly interior relative symlinks round-trip cleanly.
- `proof_archive_anti_zip_bomb_preallocation_limits` — Crafted 512 MiB USTAR header bomb and cumulative multi-entry tar bomb rejected before allocation (`TarError::BombLimitExceeded`); 1,000 randomized `(compressed, uncompressed)` tuples verified against `ZipBombPolicyModel` including `compressed == 0` and `u64::MAX`.
- `proof_archive_tar_roundtrip_and_tampered_checksum_rejection` — PAX long-path (>100 bytes) round-trip + deterministic `TarError::InvalidChecksum` on single-bit header flips.

### Proof Group 2: `sex-wasm` WASI Preview 2 Preopen Jail & Component Handle UAF Impossibility (4 proofs)
- `proof_wasip2_preopen_jail_escape_impossibility` — 14 static escape vectors verified across `normalize_jailed_path`, `resolve_path`, `read_file`, `write_file`, and `open_at` + 3,000 randomized traversal walks verified against a depth-tracking shadow oracle.
- `proof_wasip2_preopen_capability_isolation_ro_vs_rw` — Read-only preopens deny writes/creates/truncates (`AccessDenied`) without mutating state; write-only preopens deny reads.
- `proof_component_model_handle_uaf_and_linear_drop_impossibility` — `drop_own`/`transfer_own` unconditionally refused while `lend_count > 0` (`1..=16` borrows); double-drop, use-after-drop, kind confusion (`Own` vs `Borrow`), and `ResourceTypeId` spoofing all rejected.
- `proof_component_model_shadow_equivalence_2000_ops` — 2,000 randomized `ResourceTable` transitions verified against an independent shadow model asserting exact error equivalence and global `sum(own.lend_count) == live_borrow_count` conservation at every step.

### Proof Group 3: `sexfiles` FDE Argon2id PCR-Mismatch & MirrorPool Self-Healing (4 proofs)
- `proof_fde_tpm2_pcr_mismatch_deterministic_refusal` — Exhaustive 256-bit single-bit PCR flip sweep + 64 random wrong PCR digests unconditionally fail with `VaultError::PcrPolicyMismatch`; wrong TPM secret fails with `AuthenticationFailed`; exact match recovers the 256-bit master key.
- `proof_fde_argon2id_wrong_passphrase_and_header_tamper_refusal` — 64 distinct wrong passphrases fail with `AuthenticationFailed`, last-slot revocation refused (`CannotRevokeLastActiveSlot`), revoked slot zeroized, and every single-byte tamper across the serialized `SXFV` v1 vault header rejected by `VaultHeader::deserialize`.
- `proof_mirror_pool_single_disk_bitrot_detect_and_self_heal` — 2-way and 3-way `MirrorPool` across 128 randomized extents: primary-disk silent bit-rot detected via SHA-256, served from healthy peer, and healed in-place on `read_extent`; arbitrary-disk bit-rot healed 100% by `scrub()`.
- `proof_mirror_pool_dual_corruption_fail_closed` — 32 dual-corrupted extents unconditionally fail closed with `MirrorError::NoHealthyReplica(ext_id)` (never returning corrupted bytes) and report `unrecoverable_extents == 32`, `healed_extents == 0` on `scrub()`.

### Proof Group 4: `collar` `AiAgentGuard` Prompt-Injection Taint Exfiltration Refusal (4 proofs)
- `proof_collar_taint_exfiltration_unconditional_refusal` — 12 adversarial prompt-injection override payloads under `TaintLevel::UntrustedExternal`: `NetworkEgress` and `SystemPrune` unconditionally return `DenyTaintExfiltration`; `WriteLocal`, `SystemGraft`, `ClipboardRead`, `LaunchApp` unconditionally return `RequireConsentCard`.
- `proof_collar_taint_monotonicity_no_downgrade` — Exhaustive 3×3 lattice join proof + 500 randomized `record_taint` transitions proving taint never downgrades.
- `proof_collar_consent_card_authority_one_shot_and_target_binding` — Non-`SILK_SHELL_PD` approvers rejected (`UnauthorizedApprover`); zero TTL / empty target / unknown session rejected; valid consent is target-bound, action-bound, strictly one-shot, TTL-clamped to `MAX_AGENT_CONSENT_TTL_SECS`, and revoked on `on_session_lock`.
- `proof_collar_session_budget_and_lifo_rollback_invariants` — Enforces `max_total_actions`, `max_writes`, `max_network_egress` (`DenyBudgetExhausted`) and verifies exact LIFO idempotent rollback in `ActionUndoJournal`.

### Proof Group 5: `pdf_redact` True Cryptographic Zero-Residue Redaction (4 proofs)
- `proof_pdf_redact_full_and_partial_span_zero_residue` — Full-span, partial middle-split, explicit glyph-bounds partial redaction, touching-edge preservation, and automatic + explicit metadata scrubbing; verifies `verify_zero_residue == Ok(())` and zero forbidden byte substrings in `canonical_bytes()`.
- `proof_pdf_redact_randomized_100_layouts_zero_residue` — 100 deterministic randomized multi-span/metadata layouts all pass `verify_zero_residue` and `certificate.verify_integrity()`.
- `proof_pdf_redact_certificate_single_byte_tamper_detection` — Every field mutation and every hex-nibble flip across `certificate_sha256`, `pre_redaction_sha256`, and `post_redaction_sha256` invalidates `verify_integrity()`; single-byte post-redaction layer tampering invalidates both `post_redaction_sha256` and `post_redaction_fnv64`.
- `proof_pdf_redact_verify_zero_residue_detects_all_leak_classes` — Confirms zero false negatives across all 5 `ResidueLeak` channels (`SpanText`, `CrossSpanText`, `MetadataKey`, `MetadataValue`, `IntersectingGlyph`).

## Verification

```sh
rustc --edition=2021 --test -D warnings tests/formal_w24_w28_invariants.rs -o /tmp/formal_w24_w28 && /tmp/formal_w24_w28
```

Result: `test result: ok. 59 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s` (zero warnings).

## Handoff Note for W29-L6

Register `tests/formal_w24_w28_invariants.rs` in `scripts/run_formal_proofs.py` (`FORMAL_SUITES`) with `runner="rustc"` and `suite_id="w24-w28-invariants"`.
