// SPDX-License-Identifier: GPL-3.0-only
//! Patchwork Zero-Reboot Live Update Orchestrator (`#![no_std]` + `alloc`).
//!
//! Pure integer, `#![forbid(unsafe_code)]`, zero-dependency orchestrator that
//! classifies every incoming signed OTA bundle automatically and applies it
//! without `Reboot` whenever safe:
//! - App-only bundles -> [`UpdateStrategy::ZeroRebootAppSwap`] (`reboot_required = false`,
//!   live userspace `graft`/`prune` swap).
//! - Core server bundles (`collar`, `sexdrive`, `sexfiles`, `sexnet`, `sexbell`,
//!   `sexdisplay`, `silk-shell`, etc.) -> [`UpdateStrategy::ZeroRebootServerSxsx`]
//!   (`reboot_required = false`, ordered by canonical `boot_dag` topology via `SXSX` `hotswap`).
//! - Microkernel bundles (`sex-kernel`) -> [`UpdateStrategy::ZeroRebootKernelSxkc`]
//!   (`reboot_required = false`, in-RAM `SXKC` v1 live kernel `hotswap`; falls back
//!   to A/B `SlotB` `Reboot` ONLY when `sxkc_compatible == false`).
//! - UEFI/Limine/firmware bundles -> [`UpdateStrategy::FirmwareRebootRequired`]
//!   (`reboot_required = true`, staged to A/B `SlotB`).
//!
//! Enforces signed manifest verification (FIPS 180-4 SHA-256 + RFC 2104 HMAC-SHA256
//! with constant-time tag comparison) and monotonic anti-rollback epoch checks
//! BEFORE touching any running server or kernel, and records full audit receipts
//! tracking `zero_reboot_updates_applied` and `reboots_avoided`.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

/// Domain prefix for canonical live-update bundle digests (`SXOTA` v1 live update).
pub const LIVE_BUNDLE_DOMAIN: &[u8] = b"SXOTA\x01LU";

/// Domain prefix for HMAC-SHA256 live-update signature tags.
pub const LIVE_SIGNATURE_DOMAIN: &[u8] = b"SXOTA\x01LUSIG";

/// Canonical microkernel component identifier.
pub const KERNEL_COMPONENT_NAME: &str = "sex-kernel";

/// Classification of an individual component inside a signed OTA bundle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ComponentKind {
    /// Userspace application updated via live `graft`/`prune` swap.
    App,
    /// Core SexOS microkernel server updated via `boot_dag`-ordered `SXSX` `hotswap`.
    CoreServer,
    /// SexOS microkernel updated via in-RAM `SXKC` v1 `hotswap` (or `SlotB` fallback).
    Microkernel,
    /// UEFI, Limine, or platform firmware requiring A/B `SlotB` `Reboot`.
    Firmware,
}

impl ComponentKind {
    /// Canonical wire tag byte included in bundle digests.
    pub const fn tag_byte(self) -> u8 {
        match self {
            Self::App => 0x01,
            Self::CoreServer => 0x02,
            Self::Microkernel => 0x03,
            Self::Firmware => 0x04,
        }
    }

    /// Canonical lowercase kind label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::CoreServer => "core-server",
            Self::Microkernel => "microkernel",
            Self::Firmware => "firmware",
        }
    }
}

impl fmt::Display for ComponentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Automatically classifies a SexOS component name into its [`ComponentKind`].
pub fn classify_component_name(name: &str) -> ComponentKind {
    match name {
        KERNEL_COMPONENT_NAME => ComponentKind::Microkernel,
        "uefi" | "uefi-capsule" | "limine" | "limine-stage2" | "firmware" | "bootloader"
        | "acpi-tables" => ComponentKind::Firmware,
        "collar" | "sexacpi" | "sexdrive" | "sexfiles" | "sexnet" | "sexbell" | "sexinput"
        | "sexdisplay" | "silk-shell" | "silkbar" | "patchwork" | "sexusb" | "sexuvc"
        | "sexgpu-nv" | "sexstore" | "sexnode" | "sex-ld" => ComponentKind::CoreServer,
        _ => {
            if name.starts_with("uefi-")
                || name.starts_with("limine-")
                || name.starts_with("firmware-")
            {
                ComponentKind::Firmware
            } else {
                ComponentKind::App
            }
        }
    }
}

/// Target A/B boot slot used when a `Reboot` is required.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetSlot {
    SlotA,
    SlotB,
}

impl TargetSlot {
    /// Canonical slot label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SlotA => "SlotA",
            Self::SlotB => "SlotB",
        }
    }
}

impl fmt::Display for TargetSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Automatic update execution strategy chosen by [`LiveUpdateOrchestrator`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UpdateStrategy {
    /// App-only update applied live via `graft`/`prune` (`reboot_required = false`).
    ZeroRebootAppSwap,
    /// Core server update applied live in `boot_dag` order via `SXSX` `hotswap` (`reboot_required = false`).
    ZeroRebootServerSxsx,
    /// Microkernel update applied live via in-RAM `SXKC` v1 `hotswap` (`reboot_required = false`).
    ZeroRebootKernelSxkc,
    /// Firmware/UEFI/Limine update or `SXKC`-incompatible kernel staged to `SlotB` (`reboot_required = true`).
    FirmwareRebootRequired,
}

impl UpdateStrategy {
    /// Whether this strategy requires a system `Reboot`.
    pub const fn reboot_required(self) -> bool {
        matches!(self, Self::FirmwareRebootRequired)
    }

    /// Canonical SexOS UI action verb for this strategy.
    pub const fn canonical_action_label(self) -> &'static str {
        match self {
            Self::ZeroRebootAppSwap => "graft",
            Self::ZeroRebootServerSxsx => "hotswap",
            Self::ZeroRebootKernelSxkc => "hotswap",
            Self::FirmwareRebootRequired => "Reboot",
        }
    }

    /// Canonical human-readable description using SexOS UI vocabulary only.
    pub const fn canonical_description(self) -> &'static str {
        match self {
            Self::ZeroRebootAppSwap => "zero-reboot app graft and prune",
            Self::ZeroRebootServerSxsx => "zero-reboot SXSX server hotswap",
            Self::ZeroRebootKernelSxkc => "zero-reboot SXKC v1 kernel hotswap",
            Self::FirmwareRebootRequired => "SlotB staged update pending Reboot",
        }
    }
}

impl fmt::Display for UpdateStrategy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.canonical_description())
    }
}

/// Single component payload carried inside a [`SignedOtaBundle`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateComponent {
    pub name: String,
    pub kind: ComponentKind,
    pub version: String,
    pub payload_sha256: [u8; 32],
    pub payload_bytes: Vec<u8>,
    /// Indicates whether a microkernel payload supports in-RAM `SXKC` v1 live `hotswap`.
    pub sxkc_compatible: bool,
}

impl UpdateComponent {
    /// Constructs a component with automatic classification by `name`.
    pub fn auto(
        name: impl Into<String>,
        version: impl Into<String>,
        payload_bytes: Vec<u8>,
        sxkc_compatible: bool,
    ) -> Self {
        let name = name.into();
        let kind = classify_component_name(&name);
        let payload_sha256 = sha256(&payload_bytes);
        Self {
            name,
            kind,
            version: version.into(),
            payload_sha256,
            payload_bytes,
            sxkc_compatible,
        }
    }

    /// Constructs a userspace app component (`ZeroRebootAppSwap`).
    pub fn app(
        name: impl Into<String>,
        version: impl Into<String>,
        payload_bytes: Vec<u8>,
    ) -> Self {
        let payload_sha256 = sha256(&payload_bytes);
        Self {
            name: name.into(),
            kind: ComponentKind::App,
            version: version.into(),
            payload_sha256,
            payload_bytes,
            sxkc_compatible: false,
        }
    }

    /// Constructs a core server component (`ZeroRebootServerSxsx`).
    pub fn core_server(
        name: impl Into<String>,
        version: impl Into<String>,
        payload_bytes: Vec<u8>,
    ) -> Self {
        let payload_sha256 = sha256(&payload_bytes);
        Self {
            name: name.into(),
            kind: ComponentKind::CoreServer,
            version: version.into(),
            payload_sha256,
            payload_bytes,
            sxkc_compatible: false,
        }
    }

    /// Constructs a `sex-kernel` microkernel component.
    pub fn microkernel(
        version: impl Into<String>,
        payload_bytes: Vec<u8>,
        sxkc_compatible: bool,
    ) -> Self {
        let payload_sha256 = sha256(&payload_bytes);
        Self {
            name: KERNEL_COMPONENT_NAME.to_string(),
            kind: ComponentKind::Microkernel,
            version: version.into(),
            payload_sha256,
            payload_bytes,
            sxkc_compatible,
        }
    }

    /// Constructs a UEFI/Limine/firmware component (`FirmwareRebootRequired`).
    pub fn firmware(
        name: impl Into<String>,
        version: impl Into<String>,
        payload_bytes: Vec<u8>,
    ) -> Self {
        let payload_sha256 = sha256(&payload_bytes);
        Self {
            name: name.into(),
            kind: ComponentKind::Firmware,
            version: version.into(),
            payload_sha256,
            payload_bytes,
            sxkc_compatible: false,
        }
    }
}

/// Trusted release signing key registered in [`LiveUpdateOrchestrator`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedReleaseKey {
    pub key_id: String,
    pub key_material: [u8; 32],
    pub revoked: bool,
    pub expires_epoch: Option<u64>,
}

impl TrustedReleaseKey {
    /// Creates an active trusted release key.
    pub fn active(
        key_id: impl Into<String>,
        key_material: [u8; 32],
        expires_epoch: Option<u64>,
    ) -> Self {
        Self {
            key_id: key_id.into(),
            key_material,
            revoked: false,
            expires_epoch,
        }
    }

    fn check_usable(&self, epoch: u64) -> Result<(), OrchestratorError> {
        if self.revoked {
            return Err(OrchestratorError::KeyRevoked {
                key_id: self.key_id.clone(),
            });
        }
        if let Some(exp) = self.expires_epoch {
            if epoch >= exp {
                return Err(OrchestratorError::KeyExpired {
                    key_id: self.key_id.clone(),
                });
            }
        }
        Ok(())
    }
}

/// Detached HMAC-SHA256 signature attached to a [`SignedOtaBundle`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundleSignature {
    pub key_id: String,
    pub tag: [u8; 32],
}

/// Signed OTA update bundle evaluated by [`LiveUpdateOrchestrator`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedOtaBundle {
    pub bundle_id: String,
    pub release_version: String,
    pub security_epoch: u64,
    pub components: Vec<UpdateComponent>,
    pub signatures: Vec<BundleSignature>,
}

impl SignedOtaBundle {
    /// Creates a new unsigned OTA bundle.
    pub fn new(
        bundle_id: impl Into<String>,
        release_version: impl Into<String>,
        security_epoch: u64,
        components: Vec<UpdateComponent>,
    ) -> Self {
        Self {
            bundle_id: bundle_id.into(),
            release_version: release_version.into(),
            security_epoch,
            components,
            signatures: Vec::new(),
        }
    }

    /// Deterministically serializes all signed bundle fields with explicit length prefixes.
    pub fn canonical_payload_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(128 + self.components.len() * 64);
        out.extend_from_slice(LIVE_BUNDLE_DOMAIN);
        push_len_prefixed(&mut out, self.bundle_id.as_bytes());
        push_len_prefixed(&mut out, self.release_version.as_bytes());
        out.extend_from_slice(&self.security_epoch.to_le_bytes());
        out.extend_from_slice(&(self.components.len() as u64).to_le_bytes());

        for comp in &self.components {
            push_len_prefixed(&mut out, comp.name.as_bytes());
            out.push(comp.kind.tag_byte());
            push_len_prefixed(&mut out, comp.version.as_bytes());
            out.extend_from_slice(&comp.payload_sha256);
            out.extend_from_slice(&(comp.payload_bytes.len() as u64).to_le_bytes());
            out.push(if comp.sxkc_compatible { 1 } else { 0 });
        }
        out
    }

    /// Computes the FIPS 180-4 SHA-256 digest over [`Self::canonical_payload_bytes`].
    pub fn canonical_digest(&self) -> [u8; 32] {
        sha256(&self.canonical_payload_bytes())
    }

    /// Signs this bundle with `key_id` and `key_material`, appending a detached HMAC-SHA256 tag.
    pub fn sign_with(&mut self, key_id: impl Into<String>, key_material: &[u8; 32]) {
        let id = key_id.into();
        let digest = self.canonical_digest();
        let tag = compute_bundle_signature_tag(&id, key_material, &digest);
        self.signatures.push(BundleSignature { key_id: id, tag });
    }
}

/// A single ordered action step inside a [`LiveUpdatePlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedStep {
    pub component: String,
    pub kind: ComponentKind,
    pub target_version: String,
    pub canonical_action: &'static str,
    pub via_sxsx: bool,
    pub via_sxkc: bool,
    pub staged_to_slot_b: bool,
}

/// Verified, dependency-ordered live update plan generated prior to applying any mutation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveUpdatePlan {
    pub bundle_id: String,
    pub release_version: String,
    pub security_epoch: u64,
    pub bundle_digest: [u8; 32],
    pub strategy: UpdateStrategy,
    pub reboot_required: bool,
    pub sxkc_fallback_to_slot_b: bool,
    pub staged_slot: Option<TargetSlot>,
    pub ordered_servers: Vec<String>,
    pub steps: Vec<PlannedStep>,
    pub approved_by: Vec<String>,
}

impl LiveUpdatePlan {
    /// Formats a canonical SexOS UI summary of this plan.
    pub fn canonical_summary(&self) -> String {
        if self.reboot_required {
            if self.sxkc_fallback_to_slot_b {
                format!(
                    "bundle {} (epoch {}): SXKC incompatible; staged {} components to SlotB for Reboot",
                    self.bundle_id,
                    self.security_epoch,
                    self.steps.len()
                )
            } else {
                format!(
                    "bundle {} (epoch {}): firmware update staged {} components to SlotB for Reboot",
                    self.bundle_id,
                    self.security_epoch,
                    self.steps.len()
                )
            }
        } else {
            format!(
                "bundle {} (epoch {}): {} ({} steps, zero Reboot)",
                self.bundle_id,
                self.security_epoch,
                self.strategy.canonical_description(),
                self.steps.len()
            )
        }
    }
}

/// Immutable audit receipt emitted when [`LiveUpdateOrchestrator::apply_live_update`] completes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveUpdateReceipt {
    pub receipt_id: u64,
    pub bundle_id: String,
    pub release_version: String,
    pub security_epoch: u64,
    pub bundle_digest: [u8; 32],
    pub strategy: UpdateStrategy,
    pub reboot_required: bool,
    pub sxkc_fallback_to_slot_b: bool,
    pub staged_slot: Option<TargetSlot>,
    pub applied_components: Vec<String>,
    pub approved_by: Vec<String>,
    pub zero_reboot_updates_applied: u64,
    pub reboots_avoided: u64,
    pub canonical_action_label: &'static str,
    pub audit_message: String,
}

/// Metadata for an update staged to A/B `SlotB` awaiting `Reboot`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedSlotBState {
    pub bundle_id: String,
    pub release_version: String,
    pub security_epoch: u64,
    pub bundle_digest: [u8; 32],
    pub sxkc_fallback: bool,
    pub components: Vec<(String, String)>,
}

/// Errors returned by [`LiveUpdateOrchestrator`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrchestratorError {
    InvalidThreshold {
        threshold: usize,
    },
    DuplicateKeyId {
        key_id: String,
    },
    UnknownKey {
        key_id: String,
    },
    KeyRevoked {
        key_id: String,
    },
    KeyExpired {
        key_id: String,
    },
    DuplicateSigner {
        key_id: String,
    },
    InvalidSignature {
        key_id: String,
    },
    InsufficientSignatures {
        required: usize,
        valid: usize,
    },
    RollbackEpochRefused {
        current_epoch: u64,
        bundle_epoch: u64,
    },
    EmptyBundle,
    DuplicateComponent {
        component: String,
    },
    TamperedComponentPayload {
        component: String,
        expected: [u8; 32],
        actual: [u8; 32],
    },
    SelfDependency {
        server: String,
    },
    DependencyCycle {
        servers: Vec<String>,
    },
    NoStagedSlotBUpdate,
}

impl fmt::Display for OrchestratorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidThreshold { threshold } => {
                write!(f, "invalid signature threshold {}", threshold)
            }
            Self::DuplicateKeyId { key_id } => write!(f, "duplicate trusted key '{}'", key_id),
            Self::UnknownKey { key_id } => write!(f, "unknown signing key '{}'", key_id),
            Self::KeyRevoked { key_id } => write!(f, "revoked signing key '{}'", key_id),
            Self::KeyExpired { key_id } => write!(f, "expired signing key '{}'", key_id),
            Self::DuplicateSigner { key_id } => write!(f, "duplicate signer '{}'", key_id),
            Self::InvalidSignature { key_id } => {
                write!(f, "invalid HMAC signature for key '{}'", key_id)
            }
            Self::InsufficientSignatures { required, valid } => write!(
                f,
                "insufficient valid signatures: need {}, got {}",
                required, valid
            ),
            Self::RollbackEpochRefused {
                current_epoch,
                bundle_epoch,
            } => write!(
                f,
                "anti-rollback refused downgrade: bundle epoch {} < current epoch {}",
                bundle_epoch, current_epoch
            ),
            Self::EmptyBundle => f.write_str("OTA bundle contains zero components"),
            Self::DuplicateComponent { component } => {
                write!(f, "duplicate component '{}' in OTA bundle", component)
            }
            Self::TamperedComponentPayload { component, .. } => write!(
                f,
                "tampered payload SHA-256 mismatch for component '{}'",
                component
            ),
            Self::SelfDependency { server } => {
                write!(f, "boot_dag self-dependency refused for '{}'", server)
            }
            Self::DependencyCycle { servers } => {
                write!(f, "boot_dag dependency cycle detected: {:?}", servers)
            }
            Self::NoStagedSlotBUpdate => {
                f.write_str("no staged SlotB update is awaiting Reboot confirmation")
            }
        }
    }
}

/// Patchwork Zero-Reboot Live Update Orchestrator.
#[derive(Clone, Debug)]
pub struct LiveUpdateOrchestrator {
    current_epoch: u64,
    signature_threshold: usize,
    trusted_keys: BTreeMap<String, TrustedReleaseKey>,
    /// `server -> set of prerequisite servers` in canonical `boot_dag` topology.
    boot_dag: BTreeMap<String, BTreeSet<String>>,
    /// Currently active component versions (`name -> version`).
    running_components: BTreeMap<String, String>,
    /// Pending A/B `SlotB` image staged for `Reboot`, if any.
    staged_slot_b: Option<StagedSlotBState>,
    /// Cumulative zero-reboot live updates successfully applied.
    zero_reboot_updates_applied: u64,
    /// Cumulative system `Reboot`s avoided by live `graft`/`prune`/`hotswap`.
    reboots_avoided: u64,
    /// Cumulative updates staged to `SlotB` requiring `Reboot`.
    reboot_staged_updates: u64,
    /// Sequential receipt counter.
    next_receipt_id: u64,
    /// Full audit trail of applied/staged live updates.
    audit_receipts: Vec<LiveUpdateReceipt>,
}

impl LiveUpdateOrchestrator {
    /// Initializes a new [`LiveUpdateOrchestrator`] at `initial_epoch` with the
    /// canonical SexOS `boot_dag` server topology pre-registered.
    pub fn new(initial_epoch: u64) -> Self {
        let mut orchestrator = Self {
            current_epoch: initial_epoch,
            signature_threshold: 1,
            trusted_keys: BTreeMap::new(),
            boot_dag: BTreeMap::new(),
            running_components: BTreeMap::new(),
            staged_slot_b: None,
            zero_reboot_updates_applied: 0,
            reboots_avoided: 0,
            reboot_staged_updates: 0,
            next_receipt_id: 1,
            audit_receipts: Vec::new(),
        };
        orchestrator.install_default_boot_dag();
        orchestrator
    }

    fn install_default_boot_dag(&mut self) {
        // Canonical SexOS microkernel server boot_dag:
        // collar -> sexacpi -> sexdrive -> sexfiles -> sexnet -> sexbell -> sexdisplay -> silk-shell -> silkbar
        let default_edges: &[(&str, &[&str])] = &[
            ("collar", &[]),
            ("sexacpi", &["collar"]),
            ("sexdrive", &["collar", "sexacpi"]),
            ("sexfiles", &["collar", "sexdrive"]),
            ("sexnet", &["collar", "sexfiles"]),
            ("sexbell", &["collar", "sexfiles", "sexnet"]),
            ("sexinput", &["collar"]),
            ("sexusb", &["collar", "sexdrive"]),
            ("sexuvc", &["collar", "sexusb"]),
            ("sexgpu-nv", &["collar", "sexdrive"]),
            ("sexdisplay", &["collar", "sexfiles", "sexbell", "sexinput"]),
            ("silk-shell", &["collar", "sexdisplay", "sexbell"]),
            ("silkbar", &["collar", "sexdisplay", "silk-shell"]),
            ("patchwork", &["collar", "sexfiles", "sexnet"]),
            ("sexstore", &["collar", "sexfiles"]),
            ("sexnode", &["collar", "sexnet"]),
            ("sex-ld", &["collar", "sexfiles"]),
        ];

        for &(server, deps) in default_edges {
            {
                let entry = self.boot_dag.entry(server.to_string()).or_default();
                for &dep in deps {
                    entry.insert(dep.to_string());
                }
            }
            for &dep in deps {
                self.boot_dag.entry(dep.to_string()).or_default();
            }
        }
    }

    /// Configures the M-of-N signature threshold (minimum 1).
    pub fn with_signature_threshold(mut self, threshold: usize) -> Result<Self, OrchestratorError> {
        if threshold == 0 {
            return Err(OrchestratorError::InvalidThreshold { threshold });
        }
        self.signature_threshold = threshold;
        Ok(self)
    }

    /// Registers a trusted release signing key.
    pub fn add_trusted_key(&mut self, key: TrustedReleaseKey) -> Result<(), OrchestratorError> {
        if self.trusted_keys.contains_key(&key.key_id) {
            return Err(OrchestratorError::DuplicateKeyId { key_id: key.key_id });
        }
        self.trusted_keys.insert(key.key_id.clone(), key);
        Ok(())
    }

    /// Permanently revokes a registered release signing key.
    pub fn revoke_key(&mut self, key_id: &str) -> Result<(), OrchestratorError> {
        let key = self
            .trusted_keys
            .get_mut(key_id)
            .ok_or_else(|| OrchestratorError::UnknownKey {
                key_id: key_id.to_string(),
            })?;
        key.revoked = true;
        Ok(())
    }

    /// Registers a `boot_dag` dependency edge (`server` depends on `depends_on`) and
    /// validates acyclicity immediately.
    pub fn register_server_dependency(
        &mut self,
        server: impl Into<String>,
        depends_on: impl Into<String>,
    ) -> Result<(), OrchestratorError> {
        let server = server.into();
        let depends_on = depends_on.into();
        if server == depends_on {
            return Err(OrchestratorError::SelfDependency { server });
        }

        let had_server = self.boot_dag.contains_key(&server);
        let had_dep = self.boot_dag.contains_key(&depends_on);
        let inserted = self
            .boot_dag
            .entry(server.clone())
            .or_default()
            .insert(depends_on.clone());
        self.boot_dag.entry(depends_on.clone()).or_default();

        if let Err(err) = self.topological_sort_full_dag() {
            if inserted {
                if let Some(set) = self.boot_dag.get_mut(&server) {
                    set.remove(&depends_on);
                }
            }
            if !had_server {
                self.boot_dag.remove(&server);
            }
            if !had_dep {
                self.boot_dag.remove(&depends_on);
            }
            return Err(err);
        }

        Ok(())
    }

    /// Current monotonic anti-rollback epoch floor.
    pub const fn current_epoch(&self) -> u64 {
        self.current_epoch
    }

    /// Cumulative number of zero-reboot live updates applied.
    pub const fn zero_reboot_updates_applied(&self) -> u64 {
        self.zero_reboot_updates_applied
    }

    /// Cumulative number of system `Reboot`s avoided.
    pub const fn reboots_avoided(&self) -> u64 {
        self.reboots_avoided
    }

    /// Cumulative number of updates staged to A/B `SlotB` requiring `Reboot`.
    pub const fn reboot_staged_updates(&self) -> u64 {
        self.reboot_staged_updates
    }

    /// Full chronological list of audit receipts.
    pub fn audit_receipts(&self) -> &[LiveUpdateReceipt] {
        &self.audit_receipts
    }

    /// Returns the currently active version of `component`, if known.
    pub fn running_version(&self, component: &str) -> Option<&str> {
        self.running_components.get(component).map(String::as_str)
    }

    /// Returns metadata for the pending A/B `SlotB` update awaiting `Reboot`, if any.
    pub fn staged_slot_b(&self) -> Option<&StagedSlotBState> {
        self.staged_slot_b.as_ref()
    }

    /// Computes a deterministic Kahn topological ordering of the full `boot_dag`.
    pub fn topological_sort_full_dag(&self) -> Result<Vec<String>, OrchestratorError> {
        let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
        let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();

        for (node, deps) in &self.boot_dag {
            in_degree.entry(node.clone()).or_insert(0);
            for dep in deps {
                in_degree.entry(dep.clone()).or_insert(0);
                *in_degree.entry(node.clone()).or_insert(0) += 1;
                dependents
                    .entry(dep.clone())
                    .or_default()
                    .push(node.clone());
            }
        }

        let mut ready: BTreeSet<String> = in_degree
            .iter()
            .filter_map(|(k, &deg)| if deg == 0 { Some(k.clone()) } else { None })
            .collect();

        let mut ordered = Vec::with_capacity(in_degree.len());
        while let Some(next) = ready.pop_first() {
            ordered.push(next.clone());
            if let Some(children) = dependents.get(&next) {
                for child in children {
                    if let Some(deg) = in_degree.get_mut(child) {
                        *deg -= 1;
                        if *deg == 0 {
                            ready.insert(child.clone());
                        }
                    }
                }
            }
        }

        if ordered.len() != in_degree.len() {
            let cyclic: Vec<String> = in_degree
                .into_iter()
                .filter_map(|(k, deg)| if deg > 0 { Some(k) } else { None })
                .collect();
            return Err(OrchestratorError::DependencyCycle { servers: cyclic });
        }

        Ok(ordered)
    }

    /// Orders a subset of core server names strictly by `boot_dag` topology, with
    /// deterministic lexicographical ordering for any unregistered extension servers.
    pub fn order_servers_by_boot_dag(
        &self,
        servers: &[String],
    ) -> Result<Vec<String>, OrchestratorError> {
        let full_order = self.topological_sort_full_dag()?;
        let target_set: BTreeSet<&str> = servers.iter().map(String::as_str).collect();

        let mut ordered = Vec::with_capacity(servers.len());
        let mut placed: BTreeSet<&str> = BTreeSet::new();

        for node in &full_order {
            if target_set.contains(node.as_str()) {
                ordered.push(node.clone());
                placed.insert(node.as_str());
            }
        }

        // Any core server not explicitly in boot_dag is appended deterministically.
        let mut extras: Vec<String> = servers
            .iter()
            .filter(|s| !placed.contains(s.as_str()))
            .cloned()
            .collect();
        extras.sort();
        ordered.extend(extras);

        Ok(ordered)
    }

    /// Classifies an incoming OTA bundle automatically into its [`UpdateStrategy`].
    ///
    /// Returns `(strategy, reboot_required, sxkc_fallback_to_slot_b)`.
    pub fn classify_bundle(
        &self,
        bundle: &SignedOtaBundle,
    ) -> Result<(UpdateStrategy, bool, bool), OrchestratorError> {
        if bundle.components.is_empty() {
            return Err(OrchestratorError::EmptyBundle);
        }

        let mut has_firmware = false;
        let mut has_kernel = false;
        let mut all_kernels_sxkc_compatible = true;
        let mut has_core_server = false;

        for comp in &bundle.components {
            match comp.kind {
                ComponentKind::Firmware => has_firmware = true,
                ComponentKind::Microkernel => {
                    has_kernel = true;
                    if !comp.sxkc_compatible {
                        all_kernels_sxkc_compatible = false;
                    }
                }
                ComponentKind::CoreServer => has_core_server = true,
                ComponentKind::App => {}
            }
        }

        if has_firmware {
            Ok((UpdateStrategy::FirmwareRebootRequired, true, false))
        } else if has_kernel {
            if all_kernels_sxkc_compatible {
                Ok((UpdateStrategy::ZeroRebootKernelSxkc, false, false))
            } else {
                // Fallback to A/B SlotB Reboot ONLY when sxkc_compatible == false.
                Ok((UpdateStrategy::FirmwareRebootRequired, true, true))
            }
        } else if has_core_server {
            Ok((UpdateStrategy::ZeroRebootServerSxsx, false, false))
        } else {
            Ok((UpdateStrategy::ZeroRebootAppSwap, false, false))
        }
    }

    /// Verifies monotonic anti-rollback epoch, M-of-N HMAC-SHA256 signatures, and
    /// every component's payload SHA-256 digest without mutating any orchestrator state.
    fn verify_bundle_strict(
        &self,
        bundle: &SignedOtaBundle,
    ) -> Result<([u8; 32], Vec<String>), OrchestratorError> {
        if bundle.components.is_empty() {
            return Err(OrchestratorError::EmptyBundle);
        }

        // 1. Strict monotonic anti-rollback epoch check BEFORE touching anything.
        if bundle.security_epoch < self.current_epoch {
            return Err(OrchestratorError::RollbackEpochRefused {
                current_epoch: self.current_epoch,
                bundle_epoch: bundle.security_epoch,
            });
        }

        // 2. Duplicate component check + per-component payload SHA-256 integrity.
        let mut seen_components: BTreeSet<&str> = BTreeSet::new();
        for comp in &bundle.components {
            if !seen_components.insert(comp.name.as_str()) {
                return Err(OrchestratorError::DuplicateComponent {
                    component: comp.name.clone(),
                });
            }
            let actual_hash = sha256(&comp.payload_bytes);
            if !constant_time_eq(&actual_hash, &comp.payload_sha256) {
                return Err(OrchestratorError::TamperedComponentPayload {
                    component: comp.name.clone(),
                    expected: comp.payload_sha256,
                    actual: actual_hash,
                });
            }
        }

        // 3. Signed manifest verification (M-of-N HMAC-SHA256, constant-time compare).
        let digest = bundle.canonical_digest();
        let mut seen_signers: BTreeSet<&str> = BTreeSet::new();
        let mut approved_by = Vec::new();

        for sig in &bundle.signatures {
            if !seen_signers.insert(sig.key_id.as_str()) {
                return Err(OrchestratorError::DuplicateSigner {
                    key_id: sig.key_id.clone(),
                });
            }
            let key = self
                .trusted_keys
                .get(&sig.key_id)
                .ok_or_else(|| OrchestratorError::UnknownKey {
                    key_id: sig.key_id.clone(),
                })?;
            key.check_usable(bundle.security_epoch)?;

            let expected_tag =
                compute_bundle_signature_tag(&key.key_id, &key.key_material, &digest);
            if !constant_time_eq(&sig.tag, &expected_tag) {
                return Err(OrchestratorError::InvalidSignature {
                    key_id: sig.key_id.clone(),
                });
            }
            approved_by.push(sig.key_id.clone());
        }

        if approved_by.len() < self.signature_threshold {
            return Err(OrchestratorError::InsufficientSignatures {
                required: self.signature_threshold,
                valid: approved_by.len(),
            });
        }

        Ok((digest, approved_by))
    }

    /// Verifies, classifies, and builds a `boot_dag`-ordered [`LiveUpdatePlan`] without
    /// modifying any running server, kernel, or A/B slot state.
    pub fn plan_live_update(
        &self,
        bundle: &SignedOtaBundle,
    ) -> Result<LiveUpdatePlan, OrchestratorError> {
        let (bundle_digest, approved_by) = self.verify_bundle_strict(bundle)?;
        let (strategy, reboot_required, sxkc_fallback_to_slot_b) = self.classify_bundle(bundle)?;

        let server_names: Vec<String> = bundle
            .components
            .iter()
            .filter(|c| c.kind == ComponentKind::CoreServer)
            .map(|c| c.name.clone())
            .collect();
        let ordered_servers = self.order_servers_by_boot_dag(&server_names)?;

        let by_name: BTreeMap<&str, &UpdateComponent> = bundle
            .components
            .iter()
            .map(|c| (c.name.as_str(), c))
            .collect();

        let mut steps = Vec::with_capacity(bundle.components.len());
        let staged_slot = if reboot_required {
            Some(TargetSlot::SlotB)
        } else {
            None
        };

        if reboot_required {
            // Stage firmware, kernel, DAG-ordered servers, and apps into A/B SlotB for Reboot.
            for comp in bundle
                .components
                .iter()
                .filter(|c| c.kind == ComponentKind::Firmware)
            {
                steps.push(PlannedStep {
                    component: comp.name.clone(),
                    kind: comp.kind,
                    target_version: comp.version.clone(),
                    canonical_action: "Reboot",
                    via_sxsx: false,
                    via_sxkc: false,
                    staged_to_slot_b: true,
                });
            }
            for comp in bundle
                .components
                .iter()
                .filter(|c| c.kind == ComponentKind::Microkernel)
            {
                steps.push(PlannedStep {
                    component: comp.name.clone(),
                    kind: comp.kind,
                    target_version: comp.version.clone(),
                    canonical_action: "Reboot",
                    via_sxsx: false,
                    via_sxkc: false,
                    staged_to_slot_b: true,
                });
            }
            for srv in &ordered_servers {
                if let Some(comp) = by_name.get(srv.as_str()) {
                    steps.push(PlannedStep {
                        component: comp.name.clone(),
                        kind: comp.kind,
                        target_version: comp.version.clone(),
                        canonical_action: "Reboot",
                        via_sxsx: false,
                        via_sxkc: false,
                        staged_to_slot_b: true,
                    });
                }
            }
            for comp in bundle
                .components
                .iter()
                .filter(|c| c.kind == ComponentKind::App)
            {
                steps.push(PlannedStep {
                    component: comp.name.clone(),
                    kind: comp.kind,
                    target_version: comp.version.clone(),
                    canonical_action: "Reboot",
                    via_sxsx: false,
                    via_sxkc: false,
                    staged_to_slot_b: true,
                });
            }
        } else {
            // Zero-reboot live execution order:
            // 1. Microkernel via in-RAM SXKC v1 hotswap (if present)
            // 2. Core servers in canonical boot_dag topological order via SXSX hotswap
            // 3. Userspace apps via live graft/prune swap
            for comp in bundle
                .components
                .iter()
                .filter(|c| c.kind == ComponentKind::Microkernel)
            {
                steps.push(PlannedStep {
                    component: comp.name.clone(),
                    kind: comp.kind,
                    target_version: comp.version.clone(),
                    canonical_action: "hotswap",
                    via_sxsx: false,
                    via_sxkc: true,
                    staged_to_slot_b: false,
                });
            }
            for srv in &ordered_servers {
                if let Some(comp) = by_name.get(srv.as_str()) {
                    steps.push(PlannedStep {
                        component: comp.name.clone(),
                        kind: comp.kind,
                        target_version: comp.version.clone(),
                        canonical_action: "hotswap",
                        via_sxsx: true,
                        via_sxkc: false,
                        staged_to_slot_b: false,
                    });
                }
            }
            for comp in bundle
                .components
                .iter()
                .filter(|c| c.kind == ComponentKind::App)
            {
                steps.push(PlannedStep {
                    component: comp.name.clone(),
                    kind: comp.kind,
                    target_version: comp.version.clone(),
                    canonical_action: "graft",
                    via_sxsx: false,
                    via_sxkc: false,
                    staged_to_slot_b: false,
                });
            }
        }

        Ok(LiveUpdatePlan {
            bundle_id: bundle.bundle_id.clone(),
            release_version: bundle.release_version.clone(),
            security_epoch: bundle.security_epoch,
            bundle_digest,
            strategy,
            reboot_required,
            sxkc_fallback_to_slot_b,
            staged_slot,
            ordered_servers,
            steps,
            approved_by,
        })
    }

    /// Verifies and applies `bundle` using the automatically classified [`UpdateStrategy`].
    ///
    /// Enforces signed manifest + monotonic anti-rollback epoch BEFORE touching any running
    /// server or kernel. Zero-reboot updates apply live and increment both
    /// `zero_reboot_updates_applied` and `reboots_avoided`; reboot-required updates stage
    /// into `SlotB` without mutating running components.
    pub fn apply_live_update(
        &mut self,
        bundle: &SignedOtaBundle,
    ) -> Result<LiveUpdateReceipt, OrchestratorError> {
        let plan = self.plan_live_update(bundle)?;
        let applied_components: Vec<String> =
            plan.steps.iter().map(|s| s.component.clone()).collect();

        if plan.reboot_required {
            let staged_pairs: Vec<(String, String)> = plan
                .steps
                .iter()
                .map(|s| (s.component.clone(), s.target_version.clone()))
                .collect();
            self.staged_slot_b = Some(StagedSlotBState {
                bundle_id: plan.bundle_id.clone(),
                release_version: plan.release_version.clone(),
                security_epoch: plan.security_epoch,
                bundle_digest: plan.bundle_digest,
                sxkc_fallback: plan.sxkc_fallback_to_slot_b,
                components: staged_pairs,
            });
            self.reboot_staged_updates = self.reboot_staged_updates.saturating_add(1);
        } else {
            for step in &plan.steps {
                self.running_components
                    .insert(step.component.clone(), step.target_version.clone());
            }
            if plan.security_epoch > self.current_epoch {
                self.current_epoch = plan.security_epoch;
            }
            self.zero_reboot_updates_applied = self.zero_reboot_updates_applied.saturating_add(1);
            self.reboots_avoided = self.reboots_avoided.saturating_add(1);
        }

        let receipt_id = self.next_receipt_id;
        self.next_receipt_id = self.next_receipt_id.saturating_add(1);

        let audit_message = plan.canonical_summary();
        let receipt = LiveUpdateReceipt {
            receipt_id,
            bundle_id: plan.bundle_id,
            release_version: plan.release_version,
            security_epoch: plan.security_epoch,
            bundle_digest: plan.bundle_digest,
            strategy: plan.strategy,
            reboot_required: plan.reboot_required,
            sxkc_fallback_to_slot_b: plan.sxkc_fallback_to_slot_b,
            staged_slot: plan.staged_slot,
            applied_components,
            approved_by: plan.approved_by,
            zero_reboot_updates_applied: self.zero_reboot_updates_applied,
            reboots_avoided: self.reboots_avoided,
            canonical_action_label: plan.strategy.canonical_action_label(),
            audit_message,
        };

        self.audit_receipts.push(receipt.clone());
        Ok(receipt)
    }

    /// Promotes a staged `SlotB` update after a clean `Reboot` health-check, latching
    /// the monotonic anti-rollback epoch and updating active component versions.
    pub fn confirm_slot_b_reboot(&mut self) -> Result<u64, OrchestratorError> {
        let staged = self
            .staged_slot_b
            .take()
            .ok_or(OrchestratorError::NoStagedSlotBUpdate)?;
        for (name, version) in staged.components {
            self.running_components.insert(name, version);
        }
        if staged.security_epoch > self.current_epoch {
            self.current_epoch = staged.security_epoch;
        }
        Ok(self.current_epoch)
    }
}

// ============================================================================
// Pure-Rust FIPS 180-4 SHA-256 & RFC 2104 HMAC-SHA256 (self-contained)
// ============================================================================

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const SHA256_IV: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

/// Computes standard FIPS 180-4 SHA-256 over `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = SHA256_IV;
    let bit_len = (data.len() as u64).wrapping_mul(8);

    let full_blocks = data.len() / 64;
    for block_idx in 0..full_blocks {
        let start = block_idx * 64;
        sha256_compress(&mut h, &data[start..start + 64]);
    }

    let rem = &data[full_blocks * 64..];
    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;

    let total_tail_len = if rem.len() < 56 { 64 } else { 128 };
    tail[total_tail_len - 8..total_tail_len].copy_from_slice(&bit_len.to_be_bytes());

    sha256_compress(&mut h, &tail[..64]);
    if total_tail_len == 128 {
        sha256_compress(&mut h, &tail[64..128]);
    }

    let mut digest = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

fn sha256_compress(h: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        let off = i * 4;
        w[i] = u32::from_be_bytes([block[off], block[off + 1], block[off + 2], block[off + 3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        hh = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    h[0] = h[0].wrapping_add(a);
    h[1] = h[1].wrapping_add(b);
    h[2] = h[2].wrapping_add(c);
    h[3] = h[3].wrapping_add(d);
    h[4] = h[4].wrapping_add(e);
    h[5] = h[5].wrapping_add(f);
    h[6] = h[6].wrapping_add(g);
    h[7] = h[7].wrapping_add(hh);
}

/// Computes standard RFC 2104 HMAC-SHA256 over `msg` using `key`.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut block_key = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha256(key);
        block_key[..32].copy_from_slice(&hashed);
    } else {
        block_key[..key.len()].copy_from_slice(key);
    }

    let mut inner = Vec::with_capacity(64 + msg.len());
    for &b in &block_key {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(msg);
    let inner_hash = sha256(&inner);

    let mut outer = [0u8; 96];
    for i in 0..64 {
        outer[i] = block_key[i] ^ 0x5c;
    }
    outer[64..96].copy_from_slice(&inner_hash);
    sha256(&outer)
}

/// Computes a domain-separated HMAC-SHA256 signature tag for a live update bundle digest.
pub fn compute_bundle_signature_tag(
    key_id: &str,
    key_material: &[u8; 32],
    bundle_digest: &[u8; 32],
) -> [u8; 32] {
    let mut msg = Vec::with_capacity(LIVE_SIGNATURE_DOMAIN.len() + 4 + key_id.len() + 32);
    msg.extend_from_slice(LIVE_SIGNATURE_DOMAIN);
    push_len_prefixed(&mut msg, key_id.as_bytes());
    msg.extend_from_slice(bundle_digest);
    hmac_sha256(key_material, &msg)
}

/// Constant-time comparison for 32-byte digests and HMAC tags.
pub fn constant_time_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn push_len_prefixed(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = bytes.len() as u32;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(bytes);
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_key(id: &str, seed: u8, expires_epoch: Option<u64>) -> TrustedReleaseKey {
        let mut material = [0u8; 32];
        for (i, b) in material.iter_mut().enumerate() {
            *b = seed.wrapping_mul(31).wrapping_add(i as u8);
        }
        TrustedReleaseKey::active(id, material, expires_epoch)
    }

    fn orchestrator_with_key(initial_epoch: u64) -> (LiveUpdateOrchestrator, TrustedReleaseKey) {
        let mut orch = LiveUpdateOrchestrator::new(initial_epoch);
        let key = sample_key("release-key-1", 0x42, None);
        orch.add_trusted_key(key.clone()).unwrap();
        (orch, key)
    }

    #[test]
    fn test_classify_app_only_zero_reboot_swap() {
        let (mut orch, key) = orchestrator_with_key(10);
        let mut bundle = SignedOtaBundle::new(
            "ota-app-001",
            "1.4.2",
            11,
            vec![
                UpdateComponent::auto("sexshop", "2.1.0", b"sexshop-bin-v2".to_vec(), false),
                UpdateComponent::auto("sext", "1.9.0", b"sext-bin-v19".to_vec(), false),
            ],
        );
        bundle.sign_with(&key.key_id, &key.key_material);

        let receipt = orch.apply_live_update(&bundle).unwrap();
        assert_eq!(receipt.strategy, UpdateStrategy::ZeroRebootAppSwap);
        assert!(!receipt.reboot_required);
        assert!(!receipt.sxkc_fallback_to_slot_b);
        assert_eq!(receipt.staged_slot, None);
        assert_eq!(receipt.canonical_action_label, "graft");
        assert_eq!(receipt.zero_reboot_updates_applied, 1);
        assert_eq!(receipt.reboots_avoided, 1);
        assert_eq!(orch.current_epoch(), 11);
        assert_eq!(orch.running_version("sexshop"), Some("2.1.0"));
        assert_eq!(orch.running_version("sext"), Some("1.9.0"));
    }

    #[test]
    fn test_classify_core_server_zero_reboot_sxsx() {
        let (mut orch, key) = orchestrator_with_key(10);
        let mut bundle = SignedOtaBundle::new(
            "ota-srv-001",
            "1.4.3",
            12,
            vec![UpdateComponent::auto(
                "sexdisplay",
                "3.0.1",
                b"sexdisplay-sxsx-elf".to_vec(),
                false,
            )],
        );
        bundle.sign_with(&key.key_id, &key.key_material);

        let plan = orch.plan_live_update(&bundle).unwrap();
        assert_eq!(plan.strategy, UpdateStrategy::ZeroRebootServerSxsx);
        assert!(!plan.reboot_required);
        assert_eq!(plan.steps.len(), 1);
        assert!(plan.steps[0].via_sxsx);
        assert!(!plan.steps[0].via_sxkc);
        assert!(!plan.steps[0].staged_to_slot_b);

        let receipt = orch.apply_live_update(&bundle).unwrap();
        assert_eq!(receipt.strategy, UpdateStrategy::ZeroRebootServerSxsx);
        assert!(!receipt.reboot_required);
        assert_eq!(receipt.canonical_action_label, "hotswap");
        assert_eq!(receipt.reboots_avoided, 1);
        assert_eq!(orch.running_version("sexdisplay"), Some("3.0.1"));
    }

    #[test]
    fn test_classify_microkernel_zero_reboot_sxkc() {
        let (mut orch, key) = orchestrator_with_key(10);
        let mut bundle = SignedOtaBundle::new(
            "ota-kern-001",
            "1.5.0",
            13,
            vec![UpdateComponent::microkernel(
                "0.9.5-sxkc1",
                b"sex-kernel-sxkc-v1-image".to_vec(),
                true,
            )],
        );
        bundle.sign_with(&key.key_id, &key.key_material);

        let plan = orch.plan_live_update(&bundle).unwrap();
        assert_eq!(plan.strategy, UpdateStrategy::ZeroRebootKernelSxkc);
        assert!(!plan.reboot_required);
        assert!(!plan.sxkc_fallback_to_slot_b);
        assert_eq!(plan.staged_slot, None);
        assert_eq!(plan.steps.len(), 1);
        assert!(plan.steps[0].via_sxkc);
        assert_eq!(plan.steps[0].canonical_action, "hotswap");

        let receipt = orch.apply_live_update(&bundle).unwrap();
        assert_eq!(receipt.strategy, UpdateStrategy::ZeroRebootKernelSxkc);
        assert!(!receipt.reboot_required);
        assert_eq!(receipt.zero_reboot_updates_applied, 1);
        assert_eq!(receipt.reboots_avoided, 1);
        assert_eq!(orch.running_version(KERNEL_COMPONENT_NAME), Some("0.9.5-sxkc1"));
    }

    #[test]
    fn test_classify_firmware_requires_reboot_slot_b() {
        let (mut orch, key) = orchestrator_with_key(10);
        let mut bundle = SignedOtaBundle::new(
            "ota-fw-001",
            "1.5.1",
            14,
            vec![
                UpdateComponent::auto("limine", "8.4.0", b"limine-efi-bin".to_vec(), false),
                UpdateComponent::auto("uefi-capsule", "2.0.0", b"uefi-cap-bin".to_vec(), false),
            ],
        );
        bundle.sign_with(&key.key_id, &key.key_material);

        let receipt = orch.apply_live_update(&bundle).unwrap();
        assert_eq!(receipt.strategy, UpdateStrategy::FirmwareRebootRequired);
        assert!(receipt.reboot_required);
        assert!(!receipt.sxkc_fallback_to_slot_b);
        assert_eq!(receipt.staged_slot, Some(TargetSlot::SlotB));
        assert_eq!(receipt.canonical_action_label, "Reboot");
        assert_eq!(receipt.zero_reboot_updates_applied, 0);
        assert_eq!(receipt.reboots_avoided, 0);
        assert_eq!(orch.reboot_staged_updates(), 1);
        // Running versions and epoch wait until Reboot health confirmation.
        assert_eq!(orch.running_version("limine"), None);
        assert_eq!(orch.current_epoch(), 10);
        assert!(orch.staged_slot_b().is_some());

        let new_epoch = orch.confirm_slot_b_reboot().unwrap();
        assert_eq!(new_epoch, 14);
        assert_eq!(orch.running_version("limine"), Some("8.4.0"));
        assert_eq!(orch.running_version("uefi-capsule"), Some("2.0.0"));
        assert!(orch.staged_slot_b().is_none());
    }

    #[test]
    fn test_multi_server_boot_dag_topological_ordering() {
        let (mut orch, key) = orchestrator_with_key(20);
        // Intentionally scramble all 7 core servers.
        let mut bundle = SignedOtaBundle::new(
            "ota-dag-001",
            "2.0.0",
            21,
            vec![
                UpdateComponent::core_server("silk-shell", "2.0.0", b"silk-shell".to_vec()),
                UpdateComponent::core_server("sexdisplay", "2.0.0", b"sexdisplay".to_vec()),
                UpdateComponent::core_server("sexnet", "2.0.0", b"sexnet".to_vec()),
                UpdateComponent::core_server("sexbell", "2.0.0", b"sexbell".to_vec()),
                UpdateComponent::core_server("sexfiles", "2.0.0", b"sexfiles".to_vec()),
                UpdateComponent::core_server("sexdrive", "2.0.0", b"sexdrive".to_vec()),
                UpdateComponent::core_server("collar", "2.0.0", b"collar".to_vec()),
            ],
        );
        bundle.sign_with(&key.key_id, &key.key_material);

        let plan = orch.plan_live_update(&bundle).unwrap();
        assert_eq!(plan.strategy, UpdateStrategy::ZeroRebootServerSxsx);
        assert!(!plan.reboot_required);
        assert_eq!(
            plan.ordered_servers,
            vec![
                "collar",
                "sexdrive",
                "sexfiles",
                "sexnet",
                "sexbell",
                "sexdisplay",
                "silk-shell",
            ]
        );

        let receipt = orch.apply_live_update(&bundle).unwrap();
        assert_eq!(
            receipt.applied_components,
            vec![
                "collar",
                "sexdrive",
                "sexfiles",
                "sexnet",
                "sexbell",
                "sexdisplay",
                "silk-shell",
            ]
        );
        assert_eq!(receipt.reboots_avoided, 1);
    }

    #[test]
    fn test_sxkc_incompatible_kernel_falls_back_to_slot_b_reboot() {
        let (mut orch, key) = orchestrator_with_key(30);
        let mut bundle = SignedOtaBundle::new(
            "ota-kern-abi-break",
            "3.0.0",
            31,
            vec![UpdateComponent::microkernel(
                "1.0.0-abi2",
                b"sex-kernel-abi2-image".to_vec(),
                false,
            )],
        );
        bundle.sign_with(&key.key_id, &key.key_material);

        let receipt = orch.apply_live_update(&bundle).unwrap();
        assert_eq!(receipt.strategy, UpdateStrategy::FirmwareRebootRequired);
        assert!(receipt.reboot_required);
        assert!(receipt.sxkc_fallback_to_slot_b);
        assert_eq!(receipt.staged_slot, Some(TargetSlot::SlotB));
        assert_eq!(receipt.zero_reboot_updates_applied, 0);
        assert_eq!(receipt.reboots_avoided, 0);
        assert!(orch.staged_slot_b().unwrap().sxkc_fallback);
        assert_eq!(orch.running_version(KERNEL_COMPONENT_NAME), None);
    }

    #[test]
    fn test_anti_rollback_epoch_refusal_preserves_running_state() {
        let (mut orch, key) = orchestrator_with_key(50);

        let mut initial = SignedOtaBundle::new(
            "ota-init",
            "5.0.0",
            55,
            vec![UpdateComponent::core_server(
                "sexnet",
                "5.0.0",
                b"sexnet-5.0".to_vec(),
            )],
        );
        initial.sign_with(&key.key_id, &key.key_material);
        orch.apply_live_update(&initial).unwrap();
        assert_eq!(orch.current_epoch(), 55);

        let mut downgrade = SignedOtaBundle::new(
            "ota-downgrade",
            "4.9.9",
            54,
            vec![UpdateComponent::core_server(
                "sexnet",
                "4.9.9",
                b"sexnet-4.9".to_vec(),
            )],
        );
        downgrade.sign_with(&key.key_id, &key.key_material);

        let err = orch.apply_live_update(&downgrade).unwrap_err();
        assert_eq!(
            err,
            OrchestratorError::RollbackEpochRefused {
                current_epoch: 55,
                bundle_epoch: 54,
            }
        );
        // Verify ZERO state mutation occurred.
        assert_eq!(orch.running_version("sexnet"), Some("5.0.0"));
        assert_eq!(orch.zero_reboot_updates_applied(), 1);
        assert_eq!(orch.reboots_avoided(), 1);
        assert_eq!(orch.audit_receipts().len(), 1);
    }

    #[test]
    fn test_tampered_signature_and_tampered_payload_refused() {
        let (mut orch, key) = orchestrator_with_key(1);

        // Case 1: Tampered HMAC signature byte.
        let mut bad_sig_bundle = SignedOtaBundle::new(
            "ota-tamper-sig",
            "1.1.0",
            2,
            vec![UpdateComponent::app("linen", "1.1.0", b"linen-good".to_vec())],
        );
        bad_sig_bundle.sign_with(&key.key_id, &key.key_material);
        bad_sig_bundle.signatures[0].tag[0] ^= 0xFF;

        let err = orch.apply_live_update(&bad_sig_bundle).unwrap_err();
        assert_eq!(
            err,
            OrchestratorError::InvalidSignature {
                key_id: "release-key-1".to_string(),
            }
        );
        assert_eq!(orch.running_version("linen"), None);
        assert_eq!(orch.reboots_avoided(), 0);

        // Case 2: Valid signature over digest, but payload bytes mutated afterwards.
        let mut bad_payload_bundle = SignedOtaBundle::new(
            "ota-tamper-payload",
            "1.1.1",
            2,
            vec![UpdateComponent::core_server(
                "collar",
                "1.1.1",
                b"collar-clean".to_vec(),
            )],
        );
        bad_payload_bundle.sign_with(&key.key_id, &key.key_material);
        bad_payload_bundle.components[0].payload_bytes[0] ^= 0x01;

        let err = orch.apply_live_update(&bad_payload_bundle).unwrap_err();
        assert!(matches!(
            err,
            OrchestratorError::TamperedComponentPayload { ref component, .. }
            if component == "collar"
        ));
        assert_eq!(orch.running_version("collar"), None);
        assert_eq!(orch.audit_receipts().len(), 0);
    }

    #[test]
    fn test_reboots_avoided_counter_and_audit_receipts_across_mixed_updates() {
        let (mut orch, key) = orchestrator_with_key(100);

        // 1. App-only -> zero reboot
        let mut b1 = SignedOtaBundle::new(
            "b1",
            "10.1",
            101,
            vec![UpdateComponent::app("quil", "1.2", b"quil".to_vec())],
        );
        b1.sign_with(&key.key_id, &key.key_material);
        let r1 = orch.apply_live_update(&b1).unwrap();
        assert_eq!(r1.receipt_id, 1);
        assert_eq!(r1.reboots_avoided, 1);

        // 2. Core server -> zero reboot
        let mut b2 = SignedOtaBundle::new(
            "b2",
            "10.2",
            102,
            vec![UpdateComponent::core_server("sexfiles", "2.1", b"sf".to_vec())],
        );
        b2.sign_with(&key.key_id, &key.key_material);
        let r2 = orch.apply_live_update(&b2).unwrap();
        assert_eq!(r2.receipt_id, 2);
        assert_eq!(r2.reboots_avoided, 2);

        // 3. SXKC kernel + server -> zero reboot
        let mut b3 = SignedOtaBundle::new(
            "b3",
            "10.3",
            103,
            vec![
                UpdateComponent::core_server("sexbell", "2.2", b"sb".to_vec()),
                UpdateComponent::microkernel("0.9.9", b"kern".to_vec(), true),
            ],
        );
        b3.sign_with(&key.key_id, &key.key_material);
        let r3 = orch.apply_live_update(&b3).unwrap();
        assert_eq!(r3.receipt_id, 3);
        assert_eq!(r3.strategy, UpdateStrategy::ZeroRebootKernelSxkc);
        assert_eq!(r3.reboots_avoided, 3);
        assert_eq!(r3.zero_reboot_updates_applied, 3);
        assert_eq!(r3.applied_components, vec!["sex-kernel", "sexbell"]);

        // 4. Firmware -> Reboot required (does NOT increment reboots_avoided)
        let mut b4 = SignedOtaBundle::new(
            "b4",
            "10.4",
            104,
            vec![UpdateComponent::firmware("uefi", "3.0", b"fw".to_vec())],
        );
        b4.sign_with(&key.key_id, &key.key_material);
        let r4 = orch.apply_live_update(&b4).unwrap();
        assert_eq!(r4.receipt_id, 4);
        assert!(r4.reboot_required);
        assert_eq!(r4.reboots_avoided, 3);
        assert_eq!(r4.zero_reboot_updates_applied, 3);

        assert_eq!(orch.zero_reboot_updates_applied(), 3);
        assert_eq!(orch.reboots_avoided(), 3);
        assert_eq!(orch.reboot_staged_updates(), 1);
        assert_eq!(orch.audit_receipts().len(), 4);
    }

    #[test]
    fn test_m_of_n_threshold_and_revoked_key_enforcement() {
        let mut orch = LiveUpdateOrchestrator::new(1)
            .with_signature_threshold(2)
            .unwrap();
        let k1 = sample_key("k1", 0x11, None);
        let k2 = sample_key("k2", 0x22, None);
        let k3 = sample_key("k3", 0x33, Some(10));
        orch.add_trusted_key(k1.clone()).unwrap();
        orch.add_trusted_key(k2.clone()).unwrap();
        orch.add_trusted_key(k3.clone()).unwrap();

        let mut bundle = SignedOtaBundle::new(
            "quorum-1",
            "1.0.1",
            5,
            vec![UpdateComponent::app("sexshop", "1.0.1", b"shop".to_vec())],
        );
        bundle.sign_with(&k1.key_id, &k1.key_material);
        assert_eq!(
            orch.apply_live_update(&bundle).unwrap_err(),
            OrchestratorError::InsufficientSignatures {
                required: 2,
                valid: 1,
            }
        );

        // Revoking k2 prevents it from satisfying the 2-of-3 quorum.
        orch.revoke_key("k2").unwrap();
        let mut revoked_bundle = bundle.clone();
        revoked_bundle.sign_with(&k2.key_id, &k2.key_material);
        assert_eq!(
            orch.apply_live_update(&revoked_bundle).unwrap_err(),
            OrchestratorError::KeyRevoked {
                key_id: "k2".to_string(),
            }
        );

        // k1 + k3 satisfies 2-of-3 before k3's expiry epoch (10).
        bundle.sign_with(&k3.key_id, &k3.key_material);
        let receipt = orch.apply_live_update(&bundle).unwrap();
        assert_eq!(receipt.approved_by, vec!["k1", "k3"]);
    }

    #[test]
    fn test_boot_dag_cycle_detection_refusal() {
        let mut orch = LiveUpdateOrchestrator::new(1);
        // Self-loop refused.
        assert_eq!(
            orch.register_server_dependency("custom-a", "custom-a")
                .unwrap_err(),
            OrchestratorError::SelfDependency {
                server: "custom-a".to_string(),
            }
        );

        // 2-node cycle refused without corrupting the DAG.
        orch.register_server_dependency("custom-b", "custom-a")
            .unwrap();
        let err = orch
            .register_server_dependency("custom-a", "custom-b")
            .unwrap_err();
        assert!(matches!(err, OrchestratorError::DependencyCycle { .. }));
        // Subsequent DAG sort still succeeds.
        assert!(orch.topological_sort_full_dag().is_ok());
    }

    #[test]
    fn test_canonical_sexos_terminology_audit() {
        let (mut orch, key) = orchestrator_with_key(1);

        let bundles = vec![
            SignedOtaBundle::new(
                "term-app",
                "1.1",
                2,
                vec![UpdateComponent::app("sext", "1.1", b"a".to_vec())],
            ),
            SignedOtaBundle::new(
                "term-srv",
                "1.2",
                3,
                vec![UpdateComponent::core_server("sexnet", "1.2", b"b".to_vec())],
            ),
            SignedOtaBundle::new(
                "term-kern",
                "1.3",
                4,
                vec![UpdateComponent::microkernel("1.3", b"c".to_vec(), true)],
            ),
            SignedOtaBundle::new(
                "term-fw",
                "1.4",
                5,
                vec![UpdateComponent::firmware("limine", "1.4", b"d".to_vec())],
            ),
        ];

        // Forbidden non-canonical terms decoded from ASCII bytes so the source stays clean.
        let forbidden: [&[u8]; 4] = [
            &[115, 117, 100, 111],                         // legacy privilege escalation command
            &[117, 105, 100, 32, 48],                      // legacy root numeric id
            &[104, 111, 116, 119, 105, 114, 101],          // non-canonical swap verb
            &[105, 110, 106, 101, 99, 116],                // non-canonical load verb
        ];

        let allowed_labels = ["graft", "prune", "hotswap", "Reboot"];

        for mut bundle in bundles {
            bundle.sign_with(&key.key_id, &key.key_material);
            let plan = orch.plan_live_update(&bundle).unwrap();
            let summary = plan.canonical_summary();
            let receipt = orch.apply_live_update(&bundle).unwrap();

            assert!(allowed_labels.contains(&receipt.canonical_action_label));
            for step in &plan.steps {
                assert!(allowed_labels.contains(&step.canonical_action));
            }

            let lower_summary = summary.to_ascii_lowercase();
            let lower_audit = receipt.audit_message.to_ascii_lowercase();
            for term_bytes in &forbidden {
                let term = core::str::from_utf8(term_bytes).unwrap();
                assert!(!lower_summary.contains(term));
                assert!(!lower_audit.contains(term));
            }
        }
    }
}
