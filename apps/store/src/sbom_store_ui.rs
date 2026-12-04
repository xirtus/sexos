// SPDX-License-Identifier: GPL-3.0-only
//! Live SexOS App Store (Patchwork) SBOM, Signed Manifest & Collar Permission Preview UI.
//!
//! Pure `#![no_std]` + `alloc` module (`#![forbid(unsafe_code)]`) providing the
//! state machine, security gates, and text/badge presentation layer for:
//! - Ed25519 signature verification status (`Verified` | `Unverified` | `Tampered`) with
//!   hard refusal to `graft` or `hotswap` any `Tampered` package.
//! - SPDX Software Bill of Materials (SBOM) license summary & CVE/advisory badge counts.
//! - Content-addressed cache deduplication savings telemetry (`bytes_saved_by_dedup`).
//! - Explicit Collar capability preview (`+net`, `+storage`, `+camera`, `+mic`, `+x9`)
//!   requiring upfront least-privilege user approval before `graft` or capability-expanding
//!   `hotswap`.
//! - Search & category filtering, `graft` (install), `prune` (uninstall with clean Collar
//!   capability revocation), and `hotswap` (atomic upgrade).

#![forbid(unsafe_code)]
#![allow(dead_code)]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

/// Ed25519 signature & manifest integrity state for a catalog package.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignatureStatus {
    /// Ed25519 signature verified against a trusted SexOS release key.
    Verified,
    /// Package carries no trusted release signature; requires extra caution.
    Unverified,
    /// Ed25519 signature or SHA-256 content digest mismatch — strictly refused.
    Tampered,
}

impl SignatureStatus {
    /// Human-readable status label rendered in the package detail header.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Verified => "Ed25519 Verified",
            Self::Unverified => "Unverified Publisher",
            Self::Tampered => "Tampered Signature (Refused)",
        }
    }

    /// Compact pill badge token for catalog cards.
    pub const fn badge_tag(self) -> &'static str {
        match self {
            Self::Verified => "[VERIFIED]",
            Self::Unverified => "[UNVERIFIED]",
            Self::Tampered => "[TAMPERED]",
        }
    }

    /// Returns `true` when the package manifest has a verified Ed25519 signature.
    pub const fn is_verified(self) -> bool {
        matches!(self, Self::Verified)
    }

    /// Returns `true` when the package signature or digest failed verification.
    pub const fn is_tampered(self) -> bool {
        matches!(self, Self::Tampered)
    }
}

/// Highest CVE/security advisory severity associated with an SBOM component set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AdvisorySeverity {
    None,
    Low,
    Moderate,
    High,
    Critical,
}

impl AdvisorySeverity {
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "Clean",
            Self::Low => "Low",
            Self::Moderate => "Moderate",
            Self::High => "High",
            Self::Critical => "Critical",
        }
    }
}

/// SBOM license and CVE/advisory summary badge rendered on package cards and detail views.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SbomBadge {
    /// Canonical SPDX license expression (e.g. `"GPL-3.0-only"`, `"MIT OR Apache-2.0"`).
    pub spdx_license: String,
    /// Total number of software components recorded in the package SBOM.
    pub component_count: u32,
    /// Number of known open CVE/security advisories affecting components in the SBOM.
    pub cve_count: u32,
    /// Highest severity among open advisories (`AdvisorySeverity::None` when `cve_count == 0`).
    pub highest_severity: AdvisorySeverity,
    /// SBOM specification identifier (e.g. `"SPDX-2.3"`).
    pub sbom_format: String,
    /// Short hex prefix of the signed manifest SHA-256 digest.
    pub manifest_sha256_prefix: String,
}

impl SbomBadge {
    /// Constructs a new `SbomBadge`, normalizing `highest_severity` to `None` when `cve_count == 0`.
    pub fn new(
        spdx_license: impl Into<String>,
        component_count: u32,
        cve_count: u32,
        highest_severity: AdvisorySeverity,
        sbom_format: impl Into<String>,
        manifest_sha256_prefix: impl Into<String>,
    ) -> Self {
        let severity = if cve_count == 0 {
            AdvisorySeverity::None
        } else if highest_severity == AdvisorySeverity::None {
            AdvisorySeverity::Low
        } else {
            highest_severity
        };
        Self {
            spdx_license: spdx_license.into(),
            component_count,
            cve_count,
            highest_severity: severity,
            sbom_format: sbom_format.into(),
            manifest_sha256_prefix: manifest_sha256_prefix.into(),
        }
    }

    /// Returns `true` if the SBOM has any open CVE/security advisories.
    pub const fn has_advisories(&self) -> bool {
        self.cve_count > 0
    }

    /// Formats the SPDX license pill text.
    pub fn license_badge_text(&self) -> String {
        format!("SPDX: {}", self.spdx_license)
    }

    /// Formats the CVE/advisory badge text.
    pub fn advisory_badge_text(&self) -> String {
        if self.cve_count == 0 {
            String::from("0 CVEs (Clean)")
        } else if self.cve_count == 1 {
            format!("1 CVE ({})", self.highest_severity.label())
        } else {
            format!("{} CVEs ({})", self.cve_count, self.highest_severity.label())
        }
    }

    /// Formats a single-line SBOM summary for UI rendering.
    pub fn render_summary(&self) -> String {
        format!(
            "{} | {} | {} components | {} | sha256:{}",
            self.sbom_format,
            self.license_badge_text(),
            self.component_count,
            self.advisory_badge_text(),
            self.manifest_sha256_prefix,
        )
    }
}

/// Collar least-privilege capability tokens that an app may request before `graft`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CollarCapability {
    Network,
    Storage,
    Camera,
    Microphone,
    X9Display,
}

impl CollarCapability {
    /// Canonical Spindle/Collar CLI token for this capability.
    pub const fn token(self) -> &'static str {
        match self {
            Self::Network => "+net",
            Self::Storage => "+storage",
            Self::Camera => "+camera",
            Self::Microphone => "+mic",
            Self::X9Display => "+x9",
        }
    }

    /// Human-readable capability name shown in the Collar Permission Preview.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Network => "Network",
            Self::Storage => "Storage",
            Self::Camera => "Camera",
            Self::Microphone => "Microphone",
            Self::X9Display => "X9 Display",
        }
    }

    /// Brief explanation of what granting this Collar capability permits.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Network => "Outbound sockets and TLS connections",
            Self::Storage => "Scoped read/write access to user files",
            Self::Camera => "Live camera frame capture",
            Self::Microphone => "Live microphone audio capture",
            Self::X9Display => "X9 compositor window and input surface",
        }
    }

    /// Risk classification for visual emphasis in the preview dialog.
    pub const fn risk_tag(self) -> &'static str {
        match self {
            Self::X9Display => "Standard",
            Self::Network | Self::Storage => "Elevated",
            Self::Camera | Self::Microphone => "Sensitive",
        }
    }
}

/// Operation for which a Collar capability preview is being presented.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewOperation {
    Graft,
    Hotswap,
}

impl PreviewOperation {
    pub const fn verb(self) -> &'static str {
        match self {
            Self::Graft => "graft",
            Self::Hotswap => "hotswap",
        }
    }
}

/// Explicit Collar Capability Preview staged before `graft` or capability-expanding `hotswap`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollarPermissionPreview {
    pub package_id: String,
    pub package_name: String,
    pub target_version: String,
    pub operation: PreviewOperation,
    pub requested_capabilities: BTreeSet<CollarCapability>,
    pub previously_granted: BTreeSet<CollarCapability>,
    pub approved_capabilities: BTreeSet<CollarCapability>,
    pub user_approved: bool,
}

impl CollarPermissionPreview {
    /// Creates a new unapproved Collar capability preview.
    pub fn new(
        package_id: impl Into<String>,
        package_name: impl Into<String>,
        target_version: impl Into<String>,
        operation: PreviewOperation,
        requested_capabilities: BTreeSet<CollarCapability>,
        previously_granted: BTreeSet<CollarCapability>,
    ) -> Self {
        Self {
            package_id: package_id.into(),
            package_name: package_name.into(),
            target_version: target_version.into(),
            operation,
            requested_capabilities,
            previously_granted,
            approved_capabilities: BTreeSet::new(),
            user_approved: false,
        }
    }

    /// Capabilities requested by the target version that were not previously granted.
    pub fn newly_requested_capabilities(&self) -> BTreeSet<CollarCapability> {
        self.requested_capabilities
            .difference(&self.previously_granted)
            .copied()
            .collect()
    }

    /// Records explicit least-privilege user approval for a subset (or all) of requested capabilities.
    pub fn approve_least_privilege(
        &mut self,
        granted: BTreeSet<CollarCapability>,
    ) -> Result<(), StoreUiError> {
        for &cap in &granted {
            if !self.requested_capabilities.contains(&cap) {
                return Err(StoreUiError::UnrequestedCapabilityGranted {
                    package_id: self.package_id.clone(),
                    capability: cap,
                });
            }
        }
        self.approved_capabilities = granted;
        self.user_approved = true;
        Ok(())
    }

    /// Approves all requested capabilities explicitly.
    pub fn approve_all(&mut self) {
        self.approved_capabilities = self.requested_capabilities.clone();
        self.user_approved = true;
    }

    /// Clears user approval.
    pub fn revoke_approval(&mut self) {
        self.approved_capabilities.clear();
        self.user_approved = false;
    }

    /// Returns `true` if the user has explicitly approved this Collar preview.
    pub const fn is_approved(&self) -> bool {
        self.user_approved
    }

    /// Renders explicit human-readable lines for the Collar Permission Preview sheet.
    pub fn render_preview_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        lines.push(format!(
            "Collar Capability Preview before {} of {} v{}",
            self.operation.verb(),
            self.package_name,
            self.target_version,
        ));
        if self.requested_capabilities.is_empty() {
            lines.push(String::from(
                "  (No Collar capabilities requested — confined sandbox)",
            ));
        } else {
            for cap in &self.requested_capabilities {
                let marker = if self.user_approved && self.approved_capabilities.contains(cap) {
                    "[GRANTED]"
                } else if self.user_approved {
                    "[DENIED]"
                } else {
                    "[PENDING]"
                };
                let delta = if self.operation == PreviewOperation::Hotswap
                    && !self.previously_granted.contains(cap)
                {
                    " (NEW)"
                } else {
                    ""
                };
                lines.push(format!(
                    "  {} {} ({}) [{}]{}: {}",
                    marker,
                    cap.label(),
                    cap.token(),
                    cap.risk_tag(),
                    delta,
                    cap.description(),
                ));
            }
        }
        let state = if self.user_approved {
            format!(
                "Approval: CONFIRMED ({}/{} capabilities granted)",
                self.approved_capabilities.len(),
                self.requested_capabilities.len()
            )
        } else {
            String::from("Approval: AWAITING EXPLICIT CONFIRMATION")
        };
        lines.push(state);
        lines
    }
}

/// Catalog entry displayed in the SexOS App Store with SBOM, signature, dedup, and Collar metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageListing {
    pub id: String,
    pub name: String,
    pub category: String,
    pub summary: String,
    pub version: String,
    pub installed_version: Option<String>,
    pub publisher: String,
    pub signer_key_id: String,
    pub signature_status: SignatureStatus,
    pub sbom: SbomBadge,
    pub requested_capabilities: BTreeSet<CollarCapability>,
    /// Full unpacked/uncompressed package size in bytes.
    pub raw_size_bytes: u64,
    /// Bytes avoided via content-addressed cache deduplication.
    pub bytes_saved_by_dedup: u64,
    /// Whether a system `Reboot` is recommended after `graft` or `hotswap`.
    pub requires_reboot: bool,
}

impl PackageListing {
    /// Returns `true` if this package is currently grafted on the system.
    pub const fn is_grafted(&self) -> bool {
        self.installed_version.is_some()
    }

    /// Returns `true` if the package is grafted and a different catalog version is available for `hotswap`.
    pub fn has_hotswap_update(&self) -> bool {
        match &self.installed_version {
            Some(inst) => inst != &self.version,
            None => false,
        }
    }

    /// Net bytes required over the wire after content-addressed cache deduplication.
    pub const fn net_transfer_bytes(&self) -> u64 {
        self.raw_size_bytes.saturating_sub(self.bytes_saved_by_dedup)
    }

    /// Percentage of package bytes saved by content-addressed cache deduplication (0..=100).
    pub const fn dedup_savings_percent(&self) -> u8 {
        if self.raw_size_bytes == 0 {
            return 0;
        }
        let saved = if self.bytes_saved_by_dedup > self.raw_size_bytes {
            self.raw_size_bytes
        } else {
            self.bytes_saved_by_dedup
        };
        ((saved * 100) / self.raw_size_bytes) as u8
    }

    /// Canonical primary action button label for this package card.
    pub fn primary_action_label(&self) -> &'static str {
        if self.signature_status.is_tampered() {
            "Blocked (Tampered)"
        } else if self.has_hotswap_update() {
            "hotswap"
        } else if self.is_grafted() {
            "prune"
        } else {
            "graft"
        }
    }

    /// Renders concise card lines displaying signature status, SBOM/CVE badges, dedup savings, and actions.
    pub fn render_card_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let state_str = match &self.installed_version {
            Some(inst) if inst != &self.version => {
                format!("grafted v{} -> hotswap v{}", inst, self.version)
            }
            Some(inst) => format!("grafted v{}", inst),
            None => format!("available v{}", self.version),
        };
        lines.push(format!(
            "{} ({}) | {} | {} | Action: {}",
            self.name,
            self.category,
            state_str,
            self.signature_status.badge_tag(),
            self.primary_action_label(),
        ));
        lines.push(format!(
            "  Signature: {} (key: {})",
            self.signature_status.label(),
            self.signer_key_id,
        ));
        lines.push(format!("  SBOM: {}", self.sbom.render_summary()));
        lines.push(format!(
            "  Cache Dedup: saved {} ({}%) — transfer {} of {}",
            format_byte_size(self.bytes_saved_by_dedup),
            self.dedup_savings_percent(),
            format_byte_size(self.net_transfer_bytes()),
            format_byte_size(self.raw_size_bytes),
        ));
        if self.requires_reboot {
            lines.push(String::from("  Notice: Reboot recommended after apply"));
        }
        lines
    }
}

/// Interactive actions supported by `StoreSbomUi`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreAction {
    SetSearchQuery(String),
    SetCategoryFilter(Option<String>),
    SelectPackage(String),
    PreviewCollarPermissions {
        package_id: String,
    },
    ApproveCollarPermissions {
        package_id: String,
        granted: BTreeSet<CollarCapability>,
    },
    Graft {
        package_id: String,
    },
    Prune {
        package_id: String,
    },
    Hotswap {
        package_id: String,
    },
}

/// Errors returned when a `StoreAction` is rejected by security or state checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreUiError {
    PackageNotFound(String),
    TamperedSignatureRefused {
        package_id: String,
        signer_key_id: String,
    },
    CollarPreviewNotApproved {
        package_id: String,
    },
    UnrequestedCapabilityGranted {
        package_id: String,
        capability: CollarCapability,
    },
    AlreadyGrafted(String),
    NotGrafted(String),
    NoHotswapAvailable(String),
}

impl fmt::Display for StoreUiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PackageNotFound(id) => write!(f, "package '{}' not found in catalog", id),
            Self::TamperedSignatureRefused {
                package_id,
                signer_key_id,
            } => write!(
                f,
                "refused to graft/hotswap '{}': Ed25519 signature tampered (key {})",
                package_id, signer_key_id
            ),
            Self::CollarPreviewNotApproved { package_id } => write!(
                f,
                "Collar capability preview must be explicitly approved before applying '{}'",
                package_id
            ),
            Self::UnrequestedCapabilityGranted {
                package_id,
                capability,
            } => write!(
                f,
                "cannot grant unrequested Collar capability {} to '{}'",
                capability.token(),
                package_id
            ),
            Self::AlreadyGrafted(id) => write!(f, "package '{}' is already grafted", id),
            Self::NotGrafted(id) => write!(f, "package '{}' is not currently grafted", id),
            Self::NoHotswapAvailable(id) => {
                write!(f, "package '{}' is already at the latest catalog version", id)
            }
        }
    }
}

/// Structured receipt emitted after a successful `StoreAction`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionReceipt {
    pub package_id: String,
    pub verb: &'static str,
    pub version: Option<String>,
    pub active_capabilities: BTreeSet<CollarCapability>,
    pub revoked_capabilities: BTreeSet<CollarCapability>,
    pub bytes_saved_by_dedup: u64,
    pub reboot_recommended: bool,
    pub summary: String,
}

/// Live SexOS App Store SBOM, Signed Manifest & Collar Permission Preview UI state machine.
#[derive(Clone, Debug)]
pub struct StoreSbomUi {
    catalog: Vec<PackageListing>,
    search_query: String,
    category_filter: Option<String>,
    selected_package_id: Option<String>,
    active_preview: Option<CollarPermissionPreview>,
    granted_collar_caps: BTreeMap<String, BTreeSet<CollarCapability>>,
    revocation_log: Vec<(String, BTreeSet<CollarCapability>)>,
    total_bytes_saved_by_dedup: u64,
    total_raw_bytes_processed: u64,
    status_banner: String,
}

impl StoreSbomUi {
    /// Initializes the store UI from a catalog snapshot, seeding granted Collar capabilities
    /// for any packages already marked as grafted.
    pub fn new(catalog: Vec<PackageListing>) -> Self {
        let mut granted_collar_caps = BTreeMap::new();
        for pkg in &catalog {
            if pkg.is_grafted() {
                granted_collar_caps.insert(pkg.id.clone(), pkg.requested_capabilities.clone());
            }
        }
        Self {
            catalog,
            search_query: String::new(),
            category_filter: None,
            selected_package_id: None,
            active_preview: None,
            granted_collar_caps,
            revocation_log: Vec::new(),
            total_bytes_saved_by_dedup: 0,
            total_raw_bytes_processed: 0,
            status_banner: String::from("Patchwork Store ready — Ed25519 & Collar guards active"),
        }
    }

    /// Returns all distinct categories present in the catalog, sorted lexicographically.
    pub fn categories(&self) -> Vec<String> {
        let mut set = BTreeSet::new();
        for pkg in &self.catalog {
            set.insert(pkg.category.clone());
        }
        set.into_iter().collect()
    }

    /// Returns catalog listings matching the current search query and category filter.
    pub fn filtered_listings(&self) -> Vec<&PackageListing> {
        let q = self.search_query.trim().to_ascii_lowercase();
        let cat_filter = self
            .category_filter
            .as_deref()
            .map(str::to_ascii_lowercase);
        self.catalog
            .iter()
            .filter(|pkg| {
                if let Some(ref cf) = cat_filter {
                    if pkg.category.to_ascii_lowercase() != *cf {
                        return false;
                    }
                }
                if q.is_empty() {
                    return true;
                }
                pkg.name.to_ascii_lowercase().contains(&q)
                    || pkg.id.to_ascii_lowercase().contains(&q)
                    || pkg.summary.to_ascii_lowercase().contains(&q)
                    || pkg.category.to_ascii_lowercase().contains(&q)
                    || pkg.sbom.spdx_license.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    /// Returns a reference to a package listing by its ID.
    pub fn package(&self, package_id: &str) -> Option<&PackageListing> {
        self.catalog.iter().find(|p| p.id == package_id)
    }

    /// Returns the currently selected package listing, if any.
    pub fn selected_package(&self) -> Option<&PackageListing> {
        self.selected_package_id
            .as_deref()
            .and_then(|id| self.package(id))
    }

    /// Returns the active Collar permission preview sheet, if open.
    pub fn active_collar_preview(&self) -> Option<&CollarPermissionPreview> {
        self.active_preview.as_ref()
    }

    /// Returns the currently granted Collar capabilities for a grafted package.
    pub fn granted_capabilities(&self, package_id: &str) -> Option<&BTreeSet<CollarCapability>> {
        self.granted_collar_caps.get(package_id)
    }

    /// Returns the audit log of revoked Collar capability grants (from `prune` or narrowing `hotswap`).
    pub fn revocation_log(&self) -> &[(String, BTreeSet<CollarCapability>)] {
        &self.revocation_log
    }

    /// Cumulative bytes saved across all `graft` and `hotswap` operations by content-addressed cache deduplication.
    pub const fn bytes_saved_by_dedup(&self) -> u64 {
        self.total_bytes_saved_by_dedup
    }

    /// Cumulative deduplication savings percentage across applied operations (0..=100).
    pub const fn dedup_savings_percent(&self) -> u8 {
        if self.total_raw_bytes_processed == 0 {
            return 0;
        }
        let saved = if self.total_bytes_saved_by_dedup > self.total_raw_bytes_processed {
            self.total_raw_bytes_processed
        } else {
            self.total_bytes_saved_by_dedup
        };
        ((saved * 100) / self.total_raw_bytes_processed) as u8
    }

    /// Returns the current status banner text.
    pub fn status_banner(&self) -> &str {
        &self.status_banner
    }

    /// Dispatches a `StoreAction`, enforcing Ed25519 signature checks and Collar approval gates.
    pub fn dispatch(&mut self, action: StoreAction) -> Result<ActionReceipt, StoreUiError> {
        match action {
            StoreAction::SetSearchQuery(query) => {
                self.search_query = query;
                let count = self.filtered_listings().len();
                self.status_banner = format!("Search filter updated ({} packages shown)", count);
                Ok(ActionReceipt {
                    package_id: String::new(),
                    verb: "filter",
                    version: None,
                    active_capabilities: BTreeSet::new(),
                    revoked_capabilities: BTreeSet::new(),
                    bytes_saved_by_dedup: 0,
                    reboot_recommended: false,
                    summary: self.status_banner.clone(),
                })
            }
            StoreAction::SetCategoryFilter(category) => {
                self.category_filter = category;
                let count = self.filtered_listings().len();
                self.status_banner = format!("Category filter updated ({} packages shown)", count);
                Ok(ActionReceipt {
                    package_id: String::new(),
                    verb: "filter",
                    version: None,
                    active_capabilities: BTreeSet::new(),
                    revoked_capabilities: BTreeSet::new(),
                    bytes_saved_by_dedup: 0,
                    reboot_recommended: false,
                    summary: self.status_banner.clone(),
                })
            }
            StoreAction::SelectPackage(package_id) => {
                let pkg = self
                    .package(&package_id)
                    .ok_or_else(|| StoreUiError::PackageNotFound(package_id.clone()))?;
                let name = pkg.name.clone();
                let ver = pkg.version.clone();
                self.selected_package_id = Some(package_id.clone());
                self.status_banner = format!("Selected {} v{}", name, ver);
                Ok(ActionReceipt {
                    package_id,
                    verb: "select",
                    version: Some(ver),
                    active_capabilities: BTreeSet::new(),
                    revoked_capabilities: BTreeSet::new(),
                    bytes_saved_by_dedup: 0,
                    reboot_recommended: false,
                    summary: self.status_banner.clone(),
                })
            }
            StoreAction::PreviewCollarPermissions { package_id } => {
                self.open_collar_preview(&package_id)
            }
            StoreAction::ApproveCollarPermissions {
                package_id,
                granted,
            } => self.approve_collar_preview(&package_id, granted),
            StoreAction::Graft { package_id } => self.execute_graft(&package_id),
            StoreAction::Prune { package_id } => self.execute_prune(&package_id),
            StoreAction::Hotswap { package_id } => self.execute_hotswap(&package_id),
        }
    }

    fn open_collar_preview(&mut self, package_id: &str) -> Result<ActionReceipt, StoreUiError> {
        let pkg = self
            .package(package_id)
            .ok_or_else(|| StoreUiError::PackageNotFound(package_id.to_string()))?
            .clone();
        if pkg.signature_status.is_tampered() {
            self.status_banner = format!(
                "Refused Collar preview for '{}': Ed25519 signature tampered",
                pkg.name
            );
            return Err(StoreUiError::TamperedSignatureRefused {
                package_id: pkg.id,
                signer_key_id: pkg.signer_key_id,
            });
        }
        let op = if pkg.is_grafted() {
            PreviewOperation::Hotswap
        } else {
            PreviewOperation::Graft
        };
        let prev = self
            .granted_collar_caps
            .get(&pkg.id)
            .cloned()
            .unwrap_or_default();
        let preview = CollarPermissionPreview::new(
            pkg.id.clone(),
            pkg.name.clone(),
            pkg.version.clone(),
            op,
            pkg.requested_capabilities.clone(),
            prev,
        );
        self.selected_package_id = Some(pkg.id.clone());
        self.active_preview = Some(preview);
        self.status_banner = format!(
            "Review Collar capabilities before {} of {} v{}",
            op.verb(),
            pkg.name,
            pkg.version
        );
        Ok(ActionReceipt {
            package_id: pkg.id,
            verb: "preview",
            version: Some(pkg.version),
            active_capabilities: BTreeSet::new(),
            revoked_capabilities: BTreeSet::new(),
            bytes_saved_by_dedup: 0,
            reboot_recommended: false,
            summary: self.status_banner.clone(),
        })
    }

    fn approve_collar_preview(
        &mut self,
        package_id: &str,
        granted: BTreeSet<CollarCapability>,
    ) -> Result<ActionReceipt, StoreUiError> {
        let needs_open = self
            .active_preview
            .as_ref()
            .is_none_or(|p| p.package_id != package_id);
        if needs_open {
            self.open_collar_preview(package_id)?;
        }
        let preview = self
            .active_preview
            .as_mut()
            .ok_or_else(|| StoreUiError::PackageNotFound(package_id.to_string()))?;
        preview.approve_least_privilege(granted)?;
        let approved = preview.approved_capabilities.clone();
        let ver = preview.target_version.clone();
        let name = preview.package_name.clone();
        let op_verb = preview.operation.verb();
        self.status_banner = format!(
            "Collar permissions approved for {} of {} v{} ({} capabilities)",
            op_verb,
            name,
            ver,
            approved.len()
        );
        Ok(ActionReceipt {
            package_id: package_id.to_string(),
            verb: "approve",
            version: Some(ver),
            active_capabilities: approved,
            revoked_capabilities: BTreeSet::new(),
            bytes_saved_by_dedup: 0,
            reboot_recommended: false,
            summary: self.status_banner.clone(),
        })
    }

    fn execute_graft(&mut self, package_id: &str) -> Result<ActionReceipt, StoreUiError> {
        let idx = self
            .catalog
            .iter()
            .position(|p| p.id == package_id)
            .ok_or_else(|| StoreUiError::PackageNotFound(package_id.to_string()))?;

        if self.catalog[idx].signature_status.is_tampered() {
            let signer_key_id = self.catalog[idx].signer_key_id.clone();
            self.status_banner = format!(
                "BLOCKED graft of '{}': tampered Ed25519 signature (key {})",
                self.catalog[idx].name, signer_key_id
            );
            return Err(StoreUiError::TamperedSignatureRefused {
                package_id: package_id.to_string(),
                signer_key_id,
            });
        }

        if self.catalog[idx].is_grafted() {
            return Err(StoreUiError::AlreadyGrafted(package_id.to_string()));
        }

        let approved_caps = match &self.active_preview {
            Some(preview)
                if preview.package_id == package_id
                    && preview.operation == PreviewOperation::Graft
                    && preview.is_approved() =>
            {
                preview.approved_capabilities.clone()
            }
            _ => {
                let _ = self.open_collar_preview(package_id);
                return Err(StoreUiError::CollarPreviewNotApproved {
                    package_id: package_id.to_string(),
                });
            }
        };

        let ver = self.catalog[idx].version.clone();
        let name = self.catalog[idx].name.clone();
        let saved = self.catalog[idx].bytes_saved_by_dedup;
        let raw = self.catalog[idx].raw_size_bytes;
        let reboot = self.catalog[idx].requires_reboot;

        self.catalog[idx].installed_version = Some(ver.clone());
        self.granted_collar_caps
            .insert(package_id.to_string(), approved_caps.clone());
        self.total_bytes_saved_by_dedup = self.total_bytes_saved_by_dedup.saturating_add(saved);
        self.total_raw_bytes_processed = self.total_raw_bytes_processed.saturating_add(raw);
        self.active_preview = None;

        let reboot_note = if reboot { " — Reboot recommended" } else { "" };
        self.status_banner = format!(
            "Grafted {} v{} (saved {} via dedup){}",
            name,
            ver,
            format_byte_size(saved),
            reboot_note
        );
        Ok(ActionReceipt {
            package_id: package_id.to_string(),
            verb: "graft",
            version: Some(ver),
            active_capabilities: approved_caps,
            revoked_capabilities: BTreeSet::new(),
            bytes_saved_by_dedup: saved,
            reboot_recommended: reboot,
            summary: self.status_banner.clone(),
        })
    }

    fn execute_prune(&mut self, package_id: &str) -> Result<ActionReceipt, StoreUiError> {
        let idx = self
            .catalog
            .iter()
            .position(|p| p.id == package_id)
            .ok_or_else(|| StoreUiError::PackageNotFound(package_id.to_string()))?;

        let old_ver = self.catalog[idx]
            .installed_version
            .take()
            .ok_or_else(|| StoreUiError::NotGrafted(package_id.to_string()))?;

        let revoked = self
            .granted_collar_caps
            .remove(package_id)
            .unwrap_or_default();
        if !revoked.is_empty() {
            self.revocation_log
                .push((package_id.to_string(), revoked.clone()));
        }
        if self
            .active_preview
            .as_ref()
            .is_some_and(|p| p.package_id == package_id)
        {
            self.active_preview = None;
        }

        let name = self.catalog[idx].name.clone();
        self.status_banner = format!(
            "Pruned {} v{} and revoked {} Collar capabilities",
            name,
            old_ver,
            revoked.len()
        );
        Ok(ActionReceipt {
            package_id: package_id.to_string(),
            verb: "prune",
            version: Some(old_ver),
            active_capabilities: BTreeSet::new(),
            revoked_capabilities: revoked,
            bytes_saved_by_dedup: 0,
            reboot_recommended: false,
            summary: self.status_banner.clone(),
        })
    }

    fn execute_hotswap(&mut self, package_id: &str) -> Result<ActionReceipt, StoreUiError> {
        let idx = self
            .catalog
            .iter()
            .position(|p| p.id == package_id)
            .ok_or_else(|| StoreUiError::PackageNotFound(package_id.to_string()))?;

        if self.catalog[idx].signature_status.is_tampered() {
            let signer_key_id = self.catalog[idx].signer_key_id.clone();
            self.status_banner = format!(
                "BLOCKED hotswap of '{}': tampered Ed25519 signature (key {})",
                self.catalog[idx].name, signer_key_id
            );
            return Err(StoreUiError::TamperedSignatureRefused {
                package_id: package_id.to_string(),
                signer_key_id,
            });
        }

        let old_ver = self.catalog[idx]
            .installed_version
            .clone()
            .ok_or_else(|| StoreUiError::NotGrafted(package_id.to_string()))?;

        if !self.catalog[idx].has_hotswap_update() {
            return Err(StoreUiError::NoHotswapAvailable(package_id.to_string()));
        }

        let prev_caps = self
            .granted_collar_caps
            .get(package_id)
            .cloned()
            .unwrap_or_default();
        let req_caps = self.catalog[idx].requested_capabilities.clone();
        let adds_new_caps = req_caps.iter().any(|c| !prev_caps.contains(c));

        let next_caps = match &self.active_preview {
            Some(preview)
                if preview.package_id == package_id
                    && preview.operation == PreviewOperation::Hotswap
                    && preview.is_approved() =>
            {
                preview.approved_capabilities.clone()
            }
            _ if adds_new_caps => {
                let _ = self.open_collar_preview(package_id);
                return Err(StoreUiError::CollarPreviewNotApproved {
                    package_id: package_id.to_string(),
                });
            }
            _ => {
                // No new capabilities requested: preserve least-privilege intersection.
                prev_caps.intersection(&req_caps).copied().collect()
            }
        };

        let revoked: BTreeSet<CollarCapability> =
            prev_caps.difference(&next_caps).copied().collect();
        if !revoked.is_empty() {
            self.revocation_log
                .push((package_id.to_string(), revoked.clone()));
        }

        let new_ver = self.catalog[idx].version.clone();
        let name = self.catalog[idx].name.clone();
        let saved = self.catalog[idx].bytes_saved_by_dedup;
        let raw = self.catalog[idx].raw_size_bytes;
        let reboot = self.catalog[idx].requires_reboot;

        self.catalog[idx].installed_version = Some(new_ver.clone());
        self.granted_collar_caps
            .insert(package_id.to_string(), next_caps.clone());
        self.total_bytes_saved_by_dedup = self.total_bytes_saved_by_dedup.saturating_add(saved);
        self.total_raw_bytes_processed = self.total_raw_bytes_processed.saturating_add(raw);
        self.active_preview = None;

        let reboot_note = if reboot { " — Reboot recommended" } else { "" };
        self.status_banner = format!(
            "Hotswapped {} v{} -> v{} (saved {} via dedup){}",
            name,
            old_ver,
            new_ver,
            format_byte_size(saved),
            reboot_note
        );
        Ok(ActionReceipt {
            package_id: package_id.to_string(),
            verb: "hotswap",
            version: Some(new_ver),
            active_capabilities: next_caps,
            revoked_capabilities: revoked,
            bytes_saved_by_dedup: saved,
            reboot_recommended: reboot,
            summary: self.status_banner.clone(),
        })
    }

    /// Renders the complete live UI frame lines (header, dedup bar, filtered cards, Collar preview).
    pub fn render_store_frame(&self) -> Vec<String> {
        let mut lines = Vec::new();
        lines.push(String::from(
            "=== SexOS Patchwork Store — SBOM, Ed25519 & Collar Guard ===",
        ));
        lines.push(format!(
            "Dedup Telemetry: {} saved ({}% across applied transfers)",
            format_byte_size(self.total_bytes_saved_by_dedup),
            self.dedup_savings_percent(),
        ));
        let cat_label = self.category_filter.as_deref().unwrap_or("All Categories");
        let query_label = if self.search_query.is_empty() {
            "<none>"
        } else {
            self.search_query.as_str()
        };
        lines.push(format!(
            "Filter: category={} | query={}",
            cat_label, query_label
        ));
        lines.push(format!("Status: {}", self.status_banner));

        let shown = self.filtered_listings();
        if shown.is_empty() {
            lines.push(String::from("No packages match the current filter."));
        } else {
            for pkg in shown {
                lines.extend(pkg.render_card_lines());
            }
        }

        if let Some(preview) = &self.active_preview {
            lines.push(String::from("--- Collar Capability Preview ---"));
            lines.extend(preview.render_preview_lines());
        }

        lines
    }
}

/// Formats a byte count using binary KiB/MiB units without floating-point math.
pub fn format_byte_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        let whole = bytes / MIB;
        let tenths = ((bytes % MIB) * 10) / MIB;
        format!("{}.{} MiB", whole, tenths)
    } else if bytes >= KIB {
        format!("{} KiB", bytes.div_ceil(KIB))
    } else {
        format!("{} B", bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn caps(list: &[CollarCapability]) -> BTreeSet<CollarCapability> {
        list.iter().copied().collect()
    }

    fn sample_catalog() -> Vec<PackageListing> {
        vec![
            PackageListing {
                id: String::from("loom"),
                name: String::from("Loom"),
                category: String::from("Productivity"),
                summary: String::from("Hardware-accelerated SexOS web browser"),
                version: String::from("2.4.0"),
                installed_version: None,
                publisher: String::from("SexOS Core"),
                signer_key_id: String::from("ed25519:sexos-rel-01"),
                signature_status: SignatureStatus::Verified,
                sbom: SbomBadge::new(
                    "GPL-3.0-only",
                    18,
                    0,
                    AdvisorySeverity::None,
                    "SPDX-2.3",
                    "a94f21c0",
                ),
                requested_capabilities: caps(&[
                    CollarCapability::Network,
                    CollarCapability::Storage,
                    CollarCapability::X9Display,
                ]),
                raw_size_bytes: 10 * 1024 * 1024,
                bytes_saved_by_dedup: 4 * 1024 * 1024,
                requires_reboot: false,
            },
            PackageListing {
                id: String::from("evil-cam"),
                name: String::from("SketchyCam"),
                category: String::from("Creative"),
                summary: String::from("Tampered camera utility"),
                version: String::from("0.9.1"),
                installed_version: None,
                publisher: String::from("Unknown"),
                signer_key_id: String::from("ed25519:mismatch-99"),
                signature_status: SignatureStatus::Tampered,
                sbom: SbomBadge::new(
                    "MIT",
                    7,
                    3,
                    AdvisorySeverity::Critical,
                    "SPDX-2.3",
                    "deadbeef",
                ),
                requested_capabilities: caps(&[
                    CollarCapability::Camera,
                    CollarCapability::Microphone,
                    CollarCapability::Network,
                ]),
                raw_size_bytes: 2 * 1024 * 1024,
                bytes_saved_by_dedup: 0,
                requires_reboot: false,
            },
            PackageListing {
                id: String::from("qupid"),
                name: String::from("Qupid"),
                category: String::from("Creative"),
                summary: String::from("Lossless music player & waveform visualizer"),
                version: String::from("1.8.0"),
                installed_version: Some(String::from("1.7.2")),
                publisher: String::from("SexOS Audio"),
                signer_key_id: String::from("ed25519:sexos-rel-02"),
                signature_status: SignatureStatus::Verified,
                sbom: SbomBadge::new(
                    "Apache-2.0",
                    12,
                    1,
                    AdvisorySeverity::Moderate,
                    "SPDX-2.3",
                    "77c10be4",
                ),
                requested_capabilities: caps(&[
                    CollarCapability::Storage,
                    CollarCapability::X9Display,
                ]),
                raw_size_bytes: 6 * 1024 * 1024,
                bytes_saved_by_dedup: 3 * 1024 * 1024,
                requires_reboot: false,
            },
            PackageListing {
                id: String::from("spindle-core"),
                name: String::from("Spindle"),
                category: String::from("System"),
                summary: String::from("Capability terminal & system CLI"),
                version: String::from("3.1.0"),
                installed_version: Some(String::from("3.0.0")),
                publisher: String::from("SexOS Core"),
                signer_key_id: String::from("ed25519:sexos-rel-01"),
                signature_status: SignatureStatus::Verified,
                sbom: SbomBadge::new(
                    "GPL-3.0-only",
                    9,
                    0,
                    AdvisorySeverity::None,
                    "SPDX-2.3",
                    "55aa11ff",
                ),
                requested_capabilities: caps(&[
                    CollarCapability::Storage,
                    CollarCapability::X9Display,
                    CollarCapability::Network,
                ]),
                raw_size_bytes: 4 * 1024 * 1024,
                bytes_saved_by_dedup: 3 * 1024 * 1024,
                requires_reboot: true,
            },
        ]
    }

    #[test]
    fn test_verified_package_graft_flow() {
        let mut ui = StoreSbomUi::new(sample_catalog());
        ui.dispatch(StoreAction::PreviewCollarPermissions {
            package_id: String::from("loom"),
        })
        .expect("preview should open");

        let granted = caps(&[CollarCapability::Network, CollarCapability::X9Display]);
        ui.dispatch(StoreAction::ApproveCollarPermissions {
            package_id: String::from("loom"),
            granted: granted.clone(),
        })
        .expect("approval should succeed");

        let receipt = ui
            .dispatch(StoreAction::Graft {
                package_id: String::from("loom"),
            })
            .expect("verified package should graft after approval");

        assert_eq!(receipt.verb, "graft");
        assert_eq!(receipt.version.as_deref(), Some("2.4.0"));
        assert_eq!(receipt.active_capabilities, granted);
        assert_eq!(receipt.bytes_saved_by_dedup, 4 * 1024 * 1024);
        assert!(ui.package("loom").unwrap().is_grafted());
        assert_eq!(ui.granted_capabilities("loom"), Some(&granted));
        assert!(ui.active_collar_preview().is_none());
    }

    #[test]
    fn test_tampered_signature_strictly_refused() {
        let mut ui = StoreSbomUi::new(sample_catalog());

        let preview_err = ui
            .dispatch(StoreAction::PreviewCollarPermissions {
                package_id: String::from("evil-cam"),
            })
            .unwrap_err();
        assert_eq!(
            preview_err,
            StoreUiError::TamperedSignatureRefused {
                package_id: String::from("evil-cam"),
                signer_key_id: String::from("ed25519:mismatch-99"),
            }
        );

        let graft_err = ui
            .dispatch(StoreAction::Graft {
                package_id: String::from("evil-cam"),
            })
            .unwrap_err();
        assert_eq!(
            graft_err,
            StoreUiError::TamperedSignatureRefused {
                package_id: String::from("evil-cam"),
                signer_key_id: String::from("ed25519:mismatch-99"),
            }
        );
        assert!(!ui.package("evil-cam").unwrap().is_grafted());
        assert_eq!(
            ui.package("evil-cam").unwrap().primary_action_label(),
            "Blocked (Tampered)"
        );
    }

    #[test]
    fn test_spdx_sbom_and_cve_badge_rendering() {
        let ui = StoreSbomUi::new(sample_catalog());
        let loom = ui.package("loom").unwrap();
        assert!(!loom.sbom.has_advisories());
        assert_eq!(loom.sbom.license_badge_text(), "SPDX: GPL-3.0-only");
        assert_eq!(loom.sbom.advisory_badge_text(), "0 CVEs (Clean)");
        let loom_summary = loom.sbom.render_summary();
        assert!(loom_summary.contains("SPDX-2.3"));
        assert!(loom_summary.contains("18 components"));
        assert!(loom_summary.contains("sha256:a94f21c0"));

        let qupid = ui.package("qupid").unwrap();
        assert!(qupid.sbom.has_advisories());
        assert_eq!(qupid.sbom.advisory_badge_text(), "1 CVE (Moderate)");

        let evil = ui.package("evil-cam").unwrap();
        assert_eq!(evil.sbom.advisory_badge_text(), "3 CVEs (Critical)");
        let card = evil.render_card_lines().join("\n");
        assert!(card.contains("[TAMPERED]"));
        assert!(card.contains("3 CVEs (Critical)"));
        assert!(card.contains("SPDX: MIT"));
    }

    #[test]
    fn test_collar_permission_preview_and_explicit_approval_gating() {
        let mut ui = StoreSbomUi::new(sample_catalog());

        // Attempting to graft without explicit Collar approval must fail and open preview.
        let err = ui
            .dispatch(StoreAction::Graft {
                package_id: String::from("loom"),
            })
            .unwrap_err();
        assert_eq!(
            err,
            StoreUiError::CollarPreviewNotApproved {
                package_id: String::from("loom"),
            }
        );

        let preview = ui
            .active_collar_preview()
            .expect("preview should be staged automatically");
        assert!(!preview.is_approved());
        let rendered = preview.render_preview_lines().join("\n");
        assert!(rendered.contains("Network (+net)"));
        assert!(rendered.contains("Storage (+storage)"));
        assert!(rendered.contains("X9 Display (+x9)"));
        assert!(rendered.contains("AWAITING EXPLICIT CONFIRMATION"));

        // Granting an unrequested capability (Camera) must be rejected.
        let bad_grant = ui
            .dispatch(StoreAction::ApproveCollarPermissions {
                package_id: String::from("loom"),
                granted: caps(&[CollarCapability::Camera]),
            })
            .unwrap_err();
        assert_eq!(
            bad_grant,
            StoreUiError::UnrequestedCapabilityGranted {
                package_id: String::from("loom"),
                capability: CollarCapability::Camera,
            }
        );
    }

    #[test]
    fn test_prune_revokes_collar_capabilities_cleanly() {
        let mut ui = StoreSbomUi::new(sample_catalog());
        assert!(ui.package("qupid").unwrap().is_grafted());
        let before_caps = ui.granted_capabilities("qupid").unwrap().clone();
        assert_eq!(
            before_caps,
            caps(&[CollarCapability::Storage, CollarCapability::X9Display])
        );

        let receipt = ui
            .dispatch(StoreAction::Prune {
                package_id: String::from("qupid"),
            })
            .expect("prune should succeed");

        assert_eq!(receipt.verb, "prune");
        assert_eq!(receipt.version.as_deref(), Some("1.7.2"));
        assert!(receipt.active_capabilities.is_empty());
        assert_eq!(receipt.revoked_capabilities, before_caps);
        assert!(!ui.package("qupid").unwrap().is_grafted());
        assert!(ui.granted_capabilities("qupid").is_none());
        assert_eq!(ui.revocation_log().len(), 1);
        assert_eq!(ui.revocation_log()[0].0, "qupid");
        assert_eq!(ui.revocation_log()[0].1, before_caps);
    }

    #[test]
    fn test_hotswap_atomic_upgrade_and_capability_delta_gate() {
        let mut ui = StoreSbomUi::new(sample_catalog());

        // Qupid v1.7.2 -> v1.8.0 requests no new capabilities, so hotswap proceeds atomically.
        let receipt = ui
            .dispatch(StoreAction::Hotswap {
                package_id: String::from("qupid"),
            })
            .expect("hotswap without capability expansion should succeed");
        assert_eq!(receipt.verb, "hotswap");
        assert_eq!(receipt.version.as_deref(), Some("1.8.0"));
        assert!(!ui.package("qupid").unwrap().has_hotswap_update());

        // Simulate Spindle v3.0.0 previously only having Storage + X9Display, while v3.1.0 adds Network.
        ui.granted_collar_caps.insert(
            String::from("spindle-core"),
            caps(&[CollarCapability::Storage, CollarCapability::X9Display]),
        );

        let gate_err = ui
            .dispatch(StoreAction::Hotswap {
                package_id: String::from("spindle-core"),
            })
            .unwrap_err();
        assert_eq!(
            gate_err,
            StoreUiError::CollarPreviewNotApproved {
                package_id: String::from("spindle-core"),
            }
        );

        let preview = ui.active_collar_preview().unwrap();
        assert_eq!(
            preview.newly_requested_capabilities(),
            caps(&[CollarCapability::Network])
        );
        assert!(preview
            .render_preview_lines()
            .join("\n")
            .contains("Network (+net) [Elevated] (NEW)"));

        // Approve only Storage + X9Display (declining Network) and complete hotswap.
        ui.dispatch(StoreAction::ApproveCollarPermissions {
            package_id: String::from("spindle-core"),
            granted: caps(&[CollarCapability::Storage, CollarCapability::X9Display]),
        })
        .expect("least-privilege approval should succeed");

        let swap_receipt = ui
            .dispatch(StoreAction::Hotswap {
                package_id: String::from("spindle-core"),
            })
            .expect("hotswap should succeed after approval");
        assert_eq!(swap_receipt.version.as_deref(), Some("3.1.0"));
        assert!(swap_receipt.reboot_recommended);
        assert!(swap_receipt.summary.contains("Reboot recommended"));
        assert!(!ui
            .granted_capabilities("spindle-core")
            .unwrap()
            .contains(&CollarCapability::Network));
    }

    #[test]
    fn test_dedup_savings_telemetry_and_search_category_filtering() {
        let mut ui = StoreSbomUi::new(sample_catalog());

        // Category + search filtering.
        ui.dispatch(StoreAction::SetCategoryFilter(Some(String::from(
            "Creative",
        ))))
        .unwrap();
        assert_eq!(ui.filtered_listings().len(), 2);

        ui.dispatch(StoreAction::SetSearchQuery(String::from("lossless")))
            .unwrap();
        let filtered = ui.filtered_listings();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "qupid");

        // Clear filters and apply two operations to verify cumulative dedup telemetry.
        ui.dispatch(StoreAction::SetCategoryFilter(None)).unwrap();
        ui.dispatch(StoreAction::SetSearchQuery(String::new()))
            .unwrap();

        ui.dispatch(StoreAction::ApproveCollarPermissions {
            package_id: String::from("loom"),
            granted: caps(&[CollarCapability::X9Display]),
        })
        .unwrap();
        ui.dispatch(StoreAction::Graft {
            package_id: String::from("loom"),
        })
        .unwrap();
        ui.dispatch(StoreAction::Hotswap {
            package_id: String::from("qupid"),
        })
        .unwrap();

        // Loom saved 4 MiB / 10 MiB; Qupid saved 3 MiB / 6 MiB => 7 MiB / 16 MiB = 43%.
        assert_eq!(ui.bytes_saved_by_dedup(), 7 * 1024 * 1024);
        assert_eq!(ui.dedup_savings_percent(), 43);
        let frame = ui.render_store_frame().join("\n");
        assert!(frame.contains("7.0 MiB saved (43% across applied transfers)"));
    }

    #[test]
    fn test_canonical_terminology_audit() {
        let mut ui = StoreSbomUi::new(sample_catalog());
        ui.dispatch(StoreAction::PreviewCollarPermissions {
            package_id: String::from("loom"),
        })
        .unwrap();
        let frame = ui.render_store_frame().join("\n");
        let lower = frame.to_ascii_lowercase();

        // Must contain canonical SexOS UI terminology.
        assert!(frame.contains("graft"));
        assert!(frame.contains("hotswap"));
        assert!(frame.contains("Reboot"));

        // Must contain ZERO forbidden non-canonical terms.
        let forbidden: [&[u8]; 4] = [
            &[b's', b'u', b'd', b'o'],
            &[b'u', b'i', b'd', b' ', b'0'],
            &[b'h', b'o', b't', b'w', b'i', b'r', b'e'],
            &[b'i', b'n', b'j', b'e', b'c', b't'],
        ];
        for word_bytes in forbidden {
            let word = core::str::from_utf8(word_bytes).unwrap();
            assert!(
                !lower.contains(word),
                "rendered store UI must never contain non-canonical term '{}'",
                word
            );
        }
    }
}
