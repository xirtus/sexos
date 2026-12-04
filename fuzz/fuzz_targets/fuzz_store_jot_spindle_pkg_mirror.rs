// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use libfuzzer_sys::fuzz_target;

// ---------------------------------------------------------------------------
// Wave 38 Self-Hosting Dev UX & Package Registry Modules
// ---------------------------------------------------------------------------
#[allow(dead_code, unused_imports)]
#[path = "../../crates/sex-pkg/src/registry_mirror.rs"]
mod registry_mirror;

#[allow(dead_code, unused_imports)]
#[path = "../../apps/store/src/sbom_store_ui.rs"]
mod sbom_store_ui;

#[allow(dead_code, unused_imports)]
#[path = "../../apps/jot/src/ide_workspace_ui.rs"]
mod ide_workspace_ui;

#[allow(dead_code, unused_imports)]
#[path = "../../apps/spindle/src/debugger_terminal_ui.rs"]
mod debugger_terminal_ui;

use debugger_terminal_ui::{
    audit_canonical_ui_terms, GdbBreakpointKind, GdbSourceLine, KittyImageFormat,
    KittyPlacementSpec, LinkOpenVerdict, LinkRejectReason, PaneMode, SpindleAction,
    SpindleDispatchOutcome, SpindleUiController, MAX_KITTY_PLACEMENTS,
};
use ide_workspace_ui::{
    BlameLineInfo, CallStackFrame, CompletionItem, CompletionKind, DiagnosticSeverity, IdeAction,
    JotWorkspaceUi, LspDiagnostic, SymbolLocation, MAX_AUTOCOMPLETE_VISIBLE, MAX_JUMP_HISTORY,
};
use registry_mirror::{
    hex_decode, sha256, AirGapBundle, AirGapError, Comparator, DependencySpec, MirrorEndpoint,
    MirrorFetchError, MirrorPoolError, MirrorStatus, PackageManifest, QuarantineReason,
    RegistryIndex, RegistryMirrorPool, ResolveError, SemVer, VersionReq,
};
use sbom_store_ui::{
    AdvisorySeverity, CollarCapability, PackageListing, SbomBadge, SignatureStatus, StoreAction,
    StoreSbomUi, StoreUiError,
};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_u16(&mut self) -> u16 {
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_u64(&mut self) -> u64 {
        u64::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let avail = self.data.len().saturating_sub(self.pos);
        let len = (self.next_u8() as usize).min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }

    fn next_ascii(&mut self, max_len: usize) -> String {
        let raw = self.next_bytes(max_len);
        let mut s = String::with_capacity(raw.len());
        for &b in raw {
            let ch = if (0x20..=0x7E).contains(&b) {
                b as char
            } else {
                'a'
            };
            s.push(ch);
        }
        s
    }
}

/// Mode 0: `sex-pkg` multi-mirror tamper quarantine, SemVer cycle refusal & AirGapBundle fuzzing.
fn fuzz_pkg_registry_mirror_and_semver(c: &mut ByteCursor<'_>) {
    // 1. Fuzz SemVer / Comparator / VersionReq / hex_decode parsers on arbitrary strings.
    let raw_str = String::from_utf8_lossy(c.next_bytes(64)).into_owned();
    let _ = SemVer::parse(&raw_str);
    let _ = Comparator::parse(&raw_str);
    let _ = VersionReq::parse(&raw_str);
    let _ = hex_decode::<32>(&raw_str);

    // 2. Mirror tamper quarantine & automatic failover invariant.
    let payload_seed = c.next_bytes(96);
    let genuine_payload = if payload_seed.is_empty() {
        b"sexpkg-genuine-payload".to_vec()
    } else {
        payload_seed.to_vec()
    };
    let expected_digest = sha256(&genuine_payload);

    let mut tampered_payload = genuine_payload.clone();
    let flip_idx = usize::from(c.next_u8()) % tampered_payload.len();
    tampered_payload[flip_idx] ^= c.next_u8() | 1;

    let mut pool = RegistryMirrorPool::new();
    pool.add_mirror(MirrorEndpoint::new("m-primary", "https://m1.sexos.org", 0));
    pool.add_mirror(MirrorEndpoint::new("m-timeout", "https://m2.sexos.org", 5));
    pool.add_mirror(MirrorEndpoint::new("m-backup", "https://m3.sexos.org", 10));

    let verified = pool
        .fetch_verified_blob("packages/jot-1.0.0.sexpkg", expected_digest, |m, _| {
            match m.id.as_str() {
                "m-primary" => Ok(tampered_payload.clone()),
                "m-timeout" => Err(MirrorFetchError::Timeout),
                _ => Ok(genuine_payload.clone()),
            }
        })
        .expect("healthy backup mirror must succeed after primary tamper quarantine");

    assert_eq!(verified.mirror_id, "m-backup");
    assert_eq!(verified.digest, expected_digest);
    assert_eq!(verified.payload, genuine_payload);

    let primary = pool.get("m-primary").unwrap();
    assert!(
        primary.is_quarantined(),
        "mirror serving tampered blob must be immediately quarantined"
    );
    assert!(matches!(
        primary.status,
        MirrorStatus::Quarantined {
            reason: QuarantineReason::DigestMismatch { .. }
        }
    ));

    // When all remaining mirrors also serve tampered blobs, every mirror must be quarantined.
    let mut hostile_pool = RegistryMirrorPool::new();
    hostile_pool.add_mirror(MirrorEndpoint::new("bad-1", "https://bad1.invalid", 0));
    hostile_pool.add_mirror(MirrorEndpoint::new("bad-2", "https://bad2.invalid", 1));
    let hostile_res = hostile_pool.fetch_verified_blob("pkg.sexpkg", expected_digest, |_, _| {
        Ok(tampered_payload.clone())
    });
    assert!(matches!(
        hostile_res,
        Err(MirrorPoolError::AllMirrorsExhausted { .. })
    ));
    assert_eq!(hostile_pool.quarantined_mirrors().len(), 2);
    assert_eq!(
        hostile_pool.fetch_verified_blob("pkg.sexpkg", expected_digest, |_, _| {
            Ok(genuine_payload.clone())
        }),
        Err(MirrorPoolError::AllMirrorsQuarantined),
        "all-quarantined mirror pool must refuse fetches until rehabilitated"
    );

    // 3. Deterministic SemVer dependency cycle refusal invariant.
    let mut cyclic_idx = RegistryIndex::new();
    let v1 = SemVer::new(1, u32::from(c.next_u8() % 5), u32::from(c.next_u8() % 5));
    let cycle_3 = c.next_bool();
    if cycle_3 {
        cyclic_idx.publish(
            PackageManifest::new("alpha", v1, expected_digest)
                .with_dep(DependencySpec::parse("beta", ">=1.0.0").unwrap()),
        );
        cyclic_idx.publish(
            PackageManifest::new("beta", v1, expected_digest)
                .with_dep(DependencySpec::parse("gamma", ">=1.0.0").unwrap()),
        );
        cyclic_idx.publish(
            PackageManifest::new("gamma", v1, expected_digest)
                .with_dep(DependencySpec::parse("alpha", ">=1.0.0").unwrap()),
        );
    } else {
        cyclic_idx.publish(
            PackageManifest::new("alpha", v1, expected_digest)
                .with_dep(DependencySpec::parse("beta", ">=1.0.0").unwrap()),
        );
        cyclic_idx.publish(
            PackageManifest::new("beta", v1, expected_digest)
                .with_dep(DependencySpec::parse("alpha", ">=1.0.0").unwrap()),
        );
    }
    let cycle_res = cyclic_idx.resolve(&[DependencySpec::parse("alpha", ">=1.0.0").unwrap()]);
    assert!(
        matches!(cycle_res, Err(ResolveError::CycleDetected { .. })),
        "SemVer resolver must refuse cyclic dependency graphs, got {cycle_res:?}"
    );

    // 4. Acyclic diamond resolve + AirGapBundle round-trip & tamper rejection + raw fuzzing.
    let mut clean_idx = RegistryIndex::new();
    let b_leaf = b"leaf-pkg-blob".to_vec();
    let b_root = genuine_payload.clone();
    clean_idx.publish(PackageManifest::new("leaf", SemVer::new(1, 2, 0), sha256(&b_leaf)));
    clean_idx.publish(
        PackageManifest::new("root-app", SemVer::new(2, 0, 0), sha256(&b_root))
            .with_dep(DependencySpec::parse("leaf", "^1.0.0").unwrap()),
    );
    let lockfile = clean_idx
        .resolve(&[DependencySpec::parse("root-app", "^2.0.0").unwrap()])
        .expect("clean acyclic graph must resolve");
    assert!(lockfile.verify_integrity());
    let _ = lockfile.to_canonical_text();

    let mut blobs = BTreeMap::new();
    blobs.insert(String::from("leaf"), b_leaf);
    blobs.insert(String::from("root-app"), b_root);
    let bundle = AirGapBundle::export(lockfile, &blobs).expect("valid bundle export");
    let mut encoded = bundle.to_bytes();
    let decoded = AirGapBundle::from_bytes(&encoded).expect("valid bundle round-trip");
    assert!(decoded.import_into_store().is_ok());

    // Tampering any byte of the serialized bundle must fail BundleDigestMismatch.
    let tamper_pos = usize::from(c.next_u16()) % encoded.len();
    encoded[tamper_pos] ^= c.next_u8() | 1;
    assert!(
        matches!(
            AirGapBundle::from_bytes(&encoded),
            Err(AirGapError::BundleDigestMismatch { .. } | AirGapError::InvalidMagic)
        ),
        "tampered AirGapBundle bytes must be rejected"
    );

    // Direct raw fuzzing of AirGapBundle::from_bytes — must never panic.
    let _ = AirGapBundle::from_bytes(c.remaining());
}

fn pick_cap_set(mask: u8) -> BTreeSet<CollarCapability> {
    let mut set = BTreeSet::new();
    if (mask & 0x01) != 0 {
        set.insert(CollarCapability::Network);
    }
    if (mask & 0x02) != 0 {
        set.insert(CollarCapability::Storage);
    }
    if (mask & 0x04) != 0 {
        set.insert(CollarCapability::Camera);
    }
    if (mask & 0x08) != 0 {
        set.insert(CollarCapability::Microphone);
    }
    if (mask & 0x10) != 0 {
        set.insert(CollarCapability::X9Display);
    }
    set
}

/// Mode 1: `apps/store` SBOM & Collar Permission UI — tampered signature hard refusal.
fn fuzz_store_sbom_ui_tampered_refusal(c: &mut ByteCursor<'_>) {
    let tampered_caps = pick_cap_set(c.next_u8());
    let verified_caps = pick_cap_set(c.next_u8() | 0x01);

    let tampered_new = PackageListing {
        id: String::from("evil-pkg"),
        name: String::from("Evil Package"),
        category: String::from("Tools"),
        summary: c.next_ascii(24),
        version: String::from("1.0.0"),
        installed_version: None,
        publisher: String::from("untrusted"),
        signer_key_id: String::from("key-bad-01"),
        signature_status: SignatureStatus::Tampered,
        sbom: SbomBadge::new(
            "GPL-3.0-only",
            12,
            u32::from(c.next_u8() % 5),
            AdvisorySeverity::Critical,
            "SPDX-2.3",
            "deadbeef",
        ),
        requested_capabilities: tampered_caps.clone(),
        raw_size_bytes: u64::from(c.next_u32()).max(1024),
        bytes_saved_by_dedup: u64::from(c.next_u16()),
        requires_reboot: c.next_bool(),
    };

    let tampered_hotswap = PackageListing {
        id: String::from("tampered-upd"),
        name: String::from("Tampered Update"),
        category: String::from("Dev"),
        summary: String::from("Compromised hotswap candidate"),
        version: String::from("2.0.0"),
        installed_version: Some(String::from("1.9.0")),
        publisher: String::from("sexos"),
        signer_key_id: String::from("key-bad-02"),
        signature_status: SignatureStatus::Tampered,
        sbom: SbomBadge::new(
            "GPL-3.0-only",
            8,
            1,
            AdvisorySeverity::High,
            "SPDX-2.3",
            "baadf00d",
        ),
        requested_capabilities: BTreeSet::new(),
        raw_size_bytes: 4096,
        bytes_saved_by_dedup: 2048,
        requires_reboot: false,
    };

    let verified_pkg = PackageListing {
        id: String::from("jot-ide"),
        name: String::from("Jot IDE"),
        category: String::from("Dev"),
        summary: String::from("Self-hosting IDE"),
        version: String::from("1.2.0"),
        installed_version: None,
        publisher: String::from("SexOS Release"),
        signer_key_id: String::from("rel-ed25519-01"),
        signature_status: SignatureStatus::Verified,
        sbom: SbomBadge::new(
            "GPL-3.0-only",
            24,
            0,
            AdvisorySeverity::None,
            "SPDX-2.3",
            "01234567",
        ),
        requested_capabilities: verified_caps.clone(),
        raw_size_bytes: 1_048_576,
        bytes_saved_by_dedup: u64::from(c.next_u32()) % 1_048_576,
        requires_reboot: c.next_bool(),
    };

    let _ = tampered_new.render_card_lines();
    let _ = verified_pkg.render_card_lines();

    let mut ui = StoreSbomUi::new(vec![tampered_new, tampered_hotswap, verified_pkg]);

    // 1. Invariant: Tampered package MUST be refused on preview, approve, graft, and hotswap!
    assert!(matches!(
        ui.dispatch(StoreAction::PreviewCollarPermissions {
            package_id: String::from("evil-pkg"),
        }),
        Err(StoreUiError::TamperedSignatureRefused { .. })
    ));
    assert!(matches!(
        ui.dispatch(StoreAction::ApproveCollarPermissions {
            package_id: String::from("evil-pkg"),
            granted: tampered_caps,
        }),
        Err(StoreUiError::TamperedSignatureRefused { .. })
    ));
    assert!(matches!(
        ui.dispatch(StoreAction::Graft {
            package_id: String::from("evil-pkg"),
        }),
        Err(StoreUiError::TamperedSignatureRefused { .. })
    ));
    assert!(!ui.package("evil-pkg").unwrap().is_grafted());

    assert!(matches!(
        ui.dispatch(StoreAction::Hotswap {
            package_id: String::from("tampered-upd"),
        }),
        Err(StoreUiError::TamperedSignatureRefused { .. })
    ));
    assert_eq!(
        ui.package("tampered-upd")
            .unwrap()
            .installed_version
            .as_deref(),
        Some("1.9.0"),
        "tampered hotswap must not alter installed version"
    );

    // 2. Invariant: Verified package cannot be grafted without explicit Collar approval.
    assert!(matches!(
        ui.dispatch(StoreAction::Graft {
            package_id: String::from("jot-ide"),
        }),
        Err(StoreUiError::CollarPreviewNotApproved { .. })
    ));
    if let Some(preview) = ui.active_collar_preview() {
        let _ = preview.render_preview_lines();
    }

    // 3. Approving an unrequested capability must be refused.
    for cap in [
        CollarCapability::Network,
        CollarCapability::Storage,
        CollarCapability::Camera,
        CollarCapability::Microphone,
        CollarCapability::X9Display,
    ] {
        if !verified_caps.contains(&cap) {
            let mut bad_grant = verified_caps.clone();
            bad_grant.insert(cap);
            assert!(matches!(
                ui.dispatch(StoreAction::ApproveCollarPermissions {
                    package_id: String::from("jot-ide"),
                    granted: bad_grant,
                }),
                Err(StoreUiError::UnrequestedCapabilityGranted { .. })
            ));
            break;
        }
    }

    // 4. Approve least-privilege subset, graft, filter, and prune (verifying revocation).
    let _ = ui.dispatch(StoreAction::SetSearchQuery(c.next_ascii(12)));
    let _ = ui.dispatch(StoreAction::SetCategoryFilter(if c.next_bool() {
        Some(String::from("Dev"))
    } else {
        None
    }));
    let _ = ui.categories();
    let _ = ui.filtered_listings();

    ui.dispatch(StoreAction::ApproveCollarPermissions {
        package_id: String::from("jot-ide"),
        granted: verified_caps.clone(),
    })
    .expect("valid least-privilege approval must succeed");
    ui.dispatch(StoreAction::Graft {
        package_id: String::from("jot-ide"),
    })
    .expect("approved verified graft must succeed");
    assert!(ui.package("jot-ide").unwrap().is_grafted());
    let _ = ui.bytes_saved_by_dedup();
    let _ = ui.dedup_savings_percent();

    ui.dispatch(StoreAction::Prune {
        package_id: String::from("jot-ide"),
    })
    .expect("pruning grafted package must succeed");
    assert!(!ui.package("jot-ide").unwrap().is_grafted());
    assert!(ui.granted_capabilities("jot-ide").is_none());
}

/// Mode 2: `apps/jot` self-hosting IDE workspace controller fuzzing.
fn fuzz_jot_ide_workspace_ui(c: &mut ByteCursor<'_>) {
    let mut ide = JotWorkspaceUi::new();
    let files = ["src/main.rs", "src/lib.rs", "src/kernel.rs"];

    let steps = usize::from(c.next_u8() % 28) + 4;
    for _ in 0..steps {
        let path = String::from(files[usize::from(c.next_u8()) % files.len()]);
        let line = u32::from(c.next_u8() % 16);
        let col = u32::from(c.next_u8() % 40);
        match c.next_u8() % 18 {
            0 => {
                let _ = ide.dispatch(IdeAction::OpenTab {
                    path,
                    content: c.next_ascii(48),
                    git_head_content: if c.next_bool() {
                        Some(c.next_ascii(48))
                    } else {
                        None
                    },
                });
            }
            1 => {
                let _ = ide.dispatch(IdeAction::SelectTab { path });
            }
            2 => {
                let _ = ide.dispatch(IdeAction::CloseTab { path });
            }
            3 => {
                let _ = ide.dispatch(IdeAction::MoveCursor { line, col });
            }
            4 => {
                let mut text = c.next_ascii(20);
                if c.next_bool() {
                    text.push('\n');
                    text.push_str(&c.next_ascii(12));
                }
                let _ = ide.dispatch(IdeAction::InsertText { text });
            }
            5 => {
                let _ = ide.dispatch(IdeAction::ReplaceLine {
                    line,
                    text: c.next_ascii(24),
                });
            }
            6 => {
                let _ = ide.dispatch(IdeAction::SaveActiveTab);
            }
            7 => {
                let sev = match c.next_u8() % 3 {
                    0 => DiagnosticSeverity::Error,
                    1 => DiagnosticSeverity::Warning,
                    _ => DiagnosticSeverity::Hint,
                };
                let diag = LspDiagnostic::new(path.clone(), line, col, col + 4, sev, "fuzz diag")
                    .with_code("E0001");
                let _ = ide.dispatch(IdeAction::PublishDiagnostics {
                    path,
                    diagnostics: vec![diag],
                });
            }
            8 => {
                let _ = ide.dispatch(IdeAction::JumpToNextError);
            }
            9 => {
                let items = vec![
                    CompletionItem::new("spawn_organ", "fn()", CompletionKind::Function),
                    CompletionItem::new("spindle_exec", "fn()", CompletionKind::Method),
                    CompletionItem::new("StoreSbomUi", "struct", CompletionKind::Struct),
                ];
                let _ = ide.dispatch(IdeAction::OpenAutocomplete {
                    prefix: c.next_ascii(4),
                    items,
                });
            }
            10 => {
                let _ = ide.dispatch(IdeAction::FilterAutocomplete {
                    prefix: c.next_ascii(4),
                });
                let _ = ide.dispatch(IdeAction::AutocompleteNext);
                let _ = ide.dispatch(IdeAction::AutocompletePrev);
            }
            11 => {
                let _ = ide.dispatch(IdeAction::AcceptAutocomplete);
            }
            12 => {
                let sym = c.next_ascii(8);
                let _ = ide.dispatch(IdeAction::RegisterDefinition {
                    location: SymbolLocation {
                        path,
                        line: line.max(1),
                        col: col.max(1),
                        symbol: sym.clone(),
                    },
                });
                let _ = ide.dispatch(IdeAction::GotoDefinition { symbol: Some(sym) });
            }
            13 => {
                let _ = ide.dispatch(IdeAction::NavigateBack);
            }
            14 => {
                let _ = ide.dispatch(IdeAction::ToggleBreakpoint { path, line });
                let _ = ide.dispatch(IdeAction::DapStart);
            }
            15 => {
                let _ = ide.dispatch(IdeAction::DapPause {
                    path: path.clone(),
                    line,
                    call_stack: vec![CallStackFrame {
                        id: 0,
                        name: String::from("main"),
                        path,
                        line: line.max(1),
                    }],
                });
                let _ = ide.dispatch(IdeAction::DapStepOver);
                let _ = ide.dispatch(IdeAction::DapStepOut);
                let _ = ide.dispatch(IdeAction::DapContinue);
            }
            16 => {
                let expr = format!("var_{}", c.next_u8() % 4);
                let _ = ide.dispatch(IdeAction::AddWatch {
                    expression: expr.clone(),
                });
                let _ = ide.dispatch(IdeAction::UpdateWatch {
                    expression: expr,
                    value: format!("{}", c.next_u16()),
                    type_name: String::from("u64"),
                });
            }
            _ => {
                let _ = ide.dispatch(IdeAction::SetBlameInfo {
                    path,
                    entries: vec![BlameLineInfo {
                        line: line.max(1),
                        commit_short: String::from("a1b2c3d4"),
                        author: String::from("sexos-dev"),
                        date: String::from("2026-12-03"),
                        summary: String::from("wave38"),
                    }],
                });
                let _ = ide.dispatch(IdeAction::HoverBlameLine {
                    line: Some(line.max(1)),
                });
            }
        }
    }

    assert!(ide.jump_history_len() <= MAX_JUMP_HISTORY);
    let snap = ide.snapshot();
    assert!(snap.autocomplete_items.len() <= MAX_AUTOCOMPLETE_VISIBLE);
    let (errs, warns, hints) = ide.workspace_diagnostic_counts();
    assert_eq!((snap.total_errors, snap.total_warnings, snap.total_hints), (errs, warns, hints));
}

/// Mode 3: `apps/spindle` debugger & terminal UI — strict OSC 8 `javascript:` refusal.
fn fuzz_spindle_debugger_terminal_ui_osc8(c: &mut ByteCursor<'_>) {
    let mem_cap = (usize::from(c.next_u16()) + 2048).min(65536);
    let mut ctrl = SpindleUiController::with_kitty_memory_cap(
        u16::from(c.next_u8()),
        u16::from(c.next_u8()),
        mem_cap,
    );

    // Enable Collar link-open grant so scheme safety is exercised directly.
    ctrl.dispatch(SpindleAction::SetCollarLinkGrant(true))
        .unwrap();

    // 1. Security invariant: `javascript:` (any casing / whitespace) and other dangerous schemes
    // MUST ALWAYS be denied even when Collar link-open grant is enabled!
    let suffix = c.next_ascii(24);
    let dangerous_uris = [
        format!("javascript:alert({suffix})"),
        format!("  JaVaScRiPt:void({suffix})"),
        format!("vbscript:msgbox({suffix})"),
        format!("data:text/html,<script>{suffix}</script>"),
        format!("file:///etc/passwd#{suffix}"),
        format!("https://example.com/\x07{suffix}"),
    ];
    for uri in dangerous_uris {
        ctrl.dispatch(SpindleAction::RegisterOsc8Link {
            uri: uri.clone(),
            label: String::from("click"),
            anchor_line: 0,
            col_start: 0,
            col_end: 5,
        })
        .unwrap();
        let snap_links = ctrl.snapshot().osc8_links;
        let last_id = snap_links.last().unwrap().id;
        ctrl.dispatch(SpindleAction::FocusLinkById(last_id))
            .unwrap();
        let outcome = ctrl.dispatch(SpindleAction::OpenFocusedLink).unwrap();
        match outcome {
            SpindleDispatchOutcome::LinkOpen(LinkOpenVerdict::Denied { reason, .. }) => {
                assert!(
                    matches!(
                        reason,
                        LinkRejectReason::ForbiddenScheme(_)
                            | LinkRejectReason::ControlCharacters
                            | LinkRejectReason::EmptyOrOversized
                    ),
                    "dangerous OSC 8 URI '{uri}' denied with unexpected reason: {reason:?}"
                );
            }
            other => {
                panic!("dangerous OSC 8 URI '{uri}' MUST be denied, got {other:?}");
            }
        }
    }

    // 2. Collar gate invariant: without Collar grant, even https:// must be denied.
    ctrl.dispatch(SpindleAction::SetCollarLinkGrant(false))
        .unwrap();
    ctrl.dispatch(SpindleAction::RegisterOsc8Link {
        uri: String::from("https://sexos.org/docs"),
        label: String::from("docs"),
        anchor_line: 1,
        col_start: 0,
        col_end: 4,
    })
    .unwrap();
    let https_id = ctrl.snapshot().osc8_links.last().unwrap().id;
    ctrl.dispatch(SpindleAction::FocusLinkById(https_id))
        .unwrap();
    assert!(matches!(
        ctrl.dispatch(SpindleAction::OpenFocusedLink).unwrap(),
        SpindleDispatchOutcome::LinkOpen(LinkOpenVerdict::Denied {
            reason: LinkRejectReason::CollarGrantDenied,
            ..
        })
    ));

    // 3. Fuzz split panes, Kitty graphics memory cap eviction, GDB-RSP, and SXCD ingestion.
    let steps = usize::from(c.next_u8() % 20) + 4;
    for _ in 0..steps {
        let mode_a = match c.next_u8() % 3 {
            0 => PaneMode::Terminal,
            1 => PaneMode::GdbDebugger,
            _ => PaneMode::CrashInspector,
        };
        let mode_b = match c.next_u8() % 3 {
            0 => PaneMode::GdbDebugger,
            1 => PaneMode::CrashInspector,
            _ => PaneMode::Terminal,
        };
        match c.next_u8() % 11 {
            0 => {
                let _ = ctrl.dispatch(SpindleAction::SetHorizontalSplit {
                    primary: mode_a,
                    secondary: mode_b,
                    split_ratio_pct: c.next_u8(),
                });
            }
            1 => {
                let _ = ctrl.dispatch(SpindleAction::SetVerticalSplit {
                    primary: mode_a,
                    secondary: mode_b,
                    split_ratio_pct: c.next_u8(),
                });
            }
            2 => {
                let _ = ctrl.dispatch(SpindleAction::ToggleFocus);
                let _ = ctrl.dispatch(SpindleAction::SwapPanes);
            }
            3 => {
                let _ = ctrl.dispatch(SpindleAction::AppendTerminalLine(c.next_ascii(40)));
                let _ = ctrl.dispatch(SpindleAction::ScrollTerminal(i32::from(c.next_u8() as i8)));
            }
            4 => {
                let _ = ctrl.dispatch(SpindleAction::AddKittyPlacement(KittyPlacementSpec {
                    image_id: u32::from(c.next_u8()),
                    placement_id: u32::from(c.next_u8()),
                    anchor_line: u32::from(c.next_u8()),
                    grid_col: u16::from(c.next_u8()),
                    width_cols: u16::from(c.next_u8() % 32),
                    height_rows: u16::from(c.next_u8() % 16),
                    pixel_width: 64,
                    pixel_height: 64,
                    byte_size: usize::from(c.next_u16() % 4096) + 64,
                    z_index: 0,
                    format: KittyImageFormat::Rgba32,
                }));
            }
            5 => {
                let _ = ctrl.dispatch(SpindleAction::GdbAttach {
                    target_organ: String::from("jot"),
                    initial_pc: c.next_u64(),
                    initial_sp: c.next_u64(),
                    initial_bp: c.next_u64(),
                });
            }
            6 => {
                let _ = ctrl.dispatch(SpindleAction::GdbAddBreakpoint {
                    addr: c.next_u64(),
                    kind: GdbBreakpointKind::Software,
                    size: 1,
                    source_location: Some(String::from("main.rs:10")),
                });
                let _ = ctrl.dispatch(SpindleAction::GdbStepInstruction);
                let _ = ctrl.dispatch(SpindleAction::GdbDrainPendingPackets);
            }
            7 => {
                let _ = ctrl.dispatch(SpindleAction::GdbUpdateRegisters(vec![
                    (String::from("rip"), c.next_u64()),
                    (String::from("rsp"), c.next_u64()),
                ]));
                let _ = ctrl.dispatch(SpindleAction::GdbLoadSourceContext(vec![GdbSourceLine {
                    file: String::from("main.rs"),
                    line: 10,
                    addr: 0x401000,
                    text: String::from("fn main() {}"),
                    is_current: true,
                    has_breakpoint: false,
                }]));
            }
            8 => {
                let _ = ctrl.dispatch(SpindleAction::FocusNextLink);
                let _ = ctrl.dispatch(SpindleAction::FocusPrevLink);
            }
            9 => {
                // Feed raw fuzzed bytes to SXCD v1 crash dump loader — must never panic.
                let blob = c.next_bytes(160).to_vec();
                let _ = ctrl.dispatch(SpindleAction::LoadSxcdCrashDump(blob));
                let _ = ctrl.dispatch(SpindleAction::ExportSanitizedCrashReport);
            }
            _ => {
                let _ = ctrl.dispatch(SpindleAction::ResizeViewport {
                    cols: u16::from(c.next_u8()),
                    rows: u16::from(c.next_u8()),
                });
            }
        }
    }

    let snap = ctrl.snapshot();
    assert!(snap.kitty_memory_used_bytes <= snap.kitty_memory_cap_bytes);
    assert!(snap.kitty_placements.len() <= MAX_KITTY_PLACEMENTS);
    for s in snap.collect_ui_strings() {
        assert!(
            audit_canonical_ui_terms(s).is_ok(),
            "Spindle UI string violated canonical SexOS terminology: {s}"
        );
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let mut cursor = ByteCursor::new(&data[1..]);

    match mode % 5 {
        0 => fuzz_pkg_registry_mirror_and_semver(&mut cursor),
        1 => fuzz_store_sbom_ui_tampered_refusal(&mut cursor),
        2 => fuzz_jot_ide_workspace_ui(&mut cursor),
        3 => fuzz_spindle_debugger_terminal_ui_osc8(&mut cursor),
        _ => {
            fuzz_pkg_registry_mirror_and_semver(&mut cursor);
            fuzz_store_sbom_ui_tampered_refusal(&mut cursor);
            fuzz_jot_ide_workspace_ui(&mut cursor);
            fuzz_spindle_debugger_terminal_ui_osc8(&mut cursor);
        }
    }
});
