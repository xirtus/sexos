// SPDX-License-Identifier: GPL-3.0-only
//! SASOS PKU (Protection Keys for Userspace) tab sandbox policy model.
//!
//! This module computes key assignments and PKRU values and checks accesses
//! against them; it does not execute `WRPKRU` or map memory. Wiring it to the
//! hardware is future work.
//!
//! In SexOS's Single-Address-Space Operating System (SASOS) architecture, browser
//! tabs share one virtual address space and isolate origins via x86_64 hardware
//! Protection Keys for Userspace (`WRPKRU` / `RDPKRU`) with **zero CR3 page-table
//! switches** and zero TLB shootdowns on tab switches.
//!
//! Hardware PKU key allocation (16 keys, `0..=15`):
//! - Key `0` ([`PKU_KEY_SHARED_RO`]): Shared read-only assets (e.g. `SharedFontPool`,
//!   immutable glyph atlases, static browser tables). Readable by all domains,
//!   never writable by tabs.
//! - Keys `1..=14` ([`PKU_KEY_FIRST_ORIGIN`]..=[`PKU_KEY_LAST_ORIGIN`]): Dynamically
//!   assigned to active site origins (`scheme://host:port`). Same-origin tabs share
//!   a key; cross-origin tabs are strictly isolated via `PKRU` access-disable (`AD`)
//!   and write-disable (`WD`) bits. When >14 distinct origins are active, the
//!   least-recently-used (LRU) inactive origin's key is reclaimed.
//! - Key `15` ([`PKU_KEY_CHROME`]): Reserved for browser chrome / privileged UI state.
//!
//! Memory quotas are tracked per origin and globally, and coordinate directly with
//! [`TabSuspender`] to suspend idle or over-budget background tabs.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::tab_suspend::{SuspendDecision, TabSuspender};

/// Reserved PKU key for shared read-only assets (e.g. `SharedFontPool`).
pub const PKU_KEY_SHARED_RO: u8 = 0;
/// First hardware PKU key available for site origins.
pub const PKU_KEY_FIRST_ORIGIN: u8 = 1;
/// Last hardware PKU key available for site origins (inclusive).
pub const PKU_KEY_LAST_ORIGIN: u8 = 14;
/// Total number of hardware PKU keys available for site origins (`1..=14`).
pub const PKU_ORIGIN_KEY_COUNT: usize = 14;
/// Reserved PKU key for privileged browser chrome state.
pub const PKU_KEY_CHROME: u8 = 15;

/// PKRU Access-Disable (AD) bit within a 2-bit key field.
pub const PKRU_AD_BIT: u32 = 0b01;
/// PKRU Write-Disable (WD) bit within a 2-bit key field.
pub const PKRU_WD_BIT: u32 = 0b10;
/// PKRU field value permitting both reads and writes (`AD=0, WD=0`).
pub const PKRU_READ_WRITE: u32 = 0b00;
/// PKRU field value permitting reads only (`AD=0, WD=1`).
pub const PKRU_READ_ONLY: u32 = PKRU_WD_BIT;
/// PKRU field value denying both reads and writes (`AD=1, WD=1`).
pub const PKRU_DENY_ALL: u32 = PKRU_AD_BIT | PKRU_WD_BIT;

/// Default per-origin memory quota (128 MiB).
pub const DEFAULT_ORIGIN_QUOTA_BYTES: u64 = 128 * 1024 * 1024;
/// Default total sandbox memory quota across all origins (512 MiB).
pub const DEFAULT_TOTAL_SANDBOX_QUOTA_BYTES: u64 = 512 * 1024 * 1024;

/// Sets the 2-bit PKRU permission field for hardware key `key` (`0..=15`).
#[inline]
pub const fn pkru_with_key(pkru: u32, key: u8, perm_bits: u32) -> u32 {
    if key >= 16 {
        return pkru;
    }
    let shift = (key as u32) * 2;
    (pkru & !(0b11 << shift)) | ((perm_bits & 0b11) << shift)
}

/// Computes the hardware PKRU register value for a tab executing in `origin_key` (`1..=14`).
///
/// - Key `0` (`SharedFontPool` / shared RO assets): Read-Only (`WD=1, AD=0`).
/// - `origin_key`: Read-Write (`AD=0, WD=0`).
/// - All other keys (`1..=14` != `origin_key`) and Key `15` (chrome): Deny-All (`AD=1, WD=1`).
#[inline]
pub const fn pkru_for_origin_key(origin_key: u8) -> u32 {
    // Start with all 16 keys denied (0xFFFF_FFFF).
    let mut pkru = 0xFFFF_FFFFu32;
    pkru = pkru_with_key(pkru, PKU_KEY_SHARED_RO, PKRU_READ_ONLY);
    if origin_key >= PKU_KEY_FIRST_ORIGIN && origin_key <= PKU_KEY_LAST_ORIGIN {
        pkru = pkru_with_key(pkru, origin_key, PKRU_READ_WRITE);
    }
    pkru
}

/// Computes the hardware PKRU register value for browser chrome execution (Key 15).
///
/// - Key `0` (`SharedFontPool` / shared RO assets): Read-Only (`WD=1, AD=0`).
/// - Key `15` (browser chrome): Read-Write (`AD=0, WD=0`).
/// - All origin keys (`1..=14`): Deny-All (`AD=1, WD=1`) by default.
#[inline]
pub const fn pkru_for_chrome() -> u32 {
    let mut pkru = 0xFFFF_FFFFu32;
    pkru = pkru_with_key(pkru, PKU_KEY_SHARED_RO, PKRU_READ_ONLY);
    pkru = pkru_with_key(pkru, PKU_KEY_CHROME, PKRU_READ_WRITE);
    pkru
}

/// Returns `true` if `pkru` permits reads from pages tagged with `key`.
#[inline]
pub const fn pkru_allows_read(pkru: u32, key: u8) -> bool {
    if key >= 16 {
        return false;
    }
    let bits = (pkru >> ((key as u32) * 2)) & 0b11;
    (bits & PKRU_AD_BIT) == 0
}

/// Returns `true` if `pkru` permits writes to pages tagged with `key`.
#[inline]
pub const fn pkru_allows_write(pkru: u32, key: u8) -> bool {
    if key >= 16 {
        return false;
    }
    let bits = (pkru >> ((key as u32) * 2)) & 0b11;
    bits == PKRU_READ_WRITE
}

/// Canonical site origin tuple (`scheme://host:port`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SiteOrigin {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

impl SiteOrigin {
    /// Constructs a canonicalized `SiteOrigin` from explicit parts.
    pub fn new(scheme: &str, host: &str, port: u16) -> Result<Self, SandboxError> {
        let scheme = scheme.trim().to_ascii_lowercase();
        let host = host.trim().to_ascii_lowercase();
        if scheme.is_empty() || host.is_empty() {
            return Err(SandboxError::InvalidOrigin);
        }
        if !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
        {
            return Err(SandboxError::InvalidOrigin);
        }
        if host.bytes().any(|b| b.is_ascii_whitespace() || b == b'/') {
            return Err(SandboxError::InvalidOrigin);
        }
        Ok(Self { scheme, host, port })
    }

    /// Parses a URL or origin string (`scheme://host[:port][/...]`) into a canonical `SiteOrigin`.
    pub fn parse(input: &str) -> Result<Self, SandboxError> {
        let trimmed = input.trim();
        let Some(sep) = trimmed.find("://") else {
            return Err(SandboxError::InvalidOrigin);
        };
        let scheme = trimmed[..sep].to_ascii_lowercase();
        if scheme.is_empty()
            || !scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
        {
            return Err(SandboxError::InvalidOrigin);
        }

        let rest = &trimmed[sep + 3..];
        let authority_end = rest
            .find(|c| c == '/' || c == '?' || c == '#')
            .unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        if authority.is_empty() {
            return Err(SandboxError::InvalidOrigin);
        }
        // Strip optional userinfo (`user:pass@`).
        let host_port = match authority.rfind('@') {
            Some(idx) => &authority[idx + 1..],
            None => authority,
        };
        if host_port.is_empty() {
            return Err(SandboxError::InvalidOrigin);
        }

        let default_port = default_port_for_scheme(&scheme);
        let (host_raw, port) = if let Some(after_open) = host_port.strip_prefix('[') {
            // IPv6 literal: `[::1]` or `[::1]:8443`
            let Some(close) = after_open.find(']') else {
                return Err(SandboxError::InvalidOrigin);
            };
            let host_slice = &host_port[..=close + 1];
            let tail = &after_open[close + 1..];
            if tail.is_empty() {
                (host_slice, default_port)
            } else if let Some(port_str) = tail.strip_prefix(':') {
                let p = port_str
                    .parse::<u16>()
                    .map_err(|_| SandboxError::InvalidOrigin)?;
                (host_slice, p)
            } else {
                return Err(SandboxError::InvalidOrigin);
            }
        } else if let Some(colon) = host_port.rfind(':') {
            let h = &host_port[..colon];
            let port_str = &host_port[colon + 1..];
            let p = port_str
                .parse::<u16>()
                .map_err(|_| SandboxError::InvalidOrigin)?;
            (h, p)
        } else {
            (host_port, default_port)
        };

        let host = host_raw.to_ascii_lowercase();
        if host.is_empty() || host.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err(SandboxError::InvalidOrigin);
        }

        Ok(Self { scheme, host, port })
    }

    /// Returns the canonical `scheme://host:port` representation.
    pub fn canonical(&self) -> String {
        format!("{}://{}:{}", self.scheme, self.host, self.port)
    }
}

#[inline]
fn default_port_for_scheme(scheme: &str) -> u16 {
    match scheme {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        "ftp" => 21,
        _ => 0,
    }
}

/// Memory access type checked against the active PKRU register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessKind {
    Read,
    Write,
}

/// Errors produced by [`PkuTabSandbox`] operations and isolation checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxError {
    /// Origin string could not be parsed as `scheme://host[:port]`.
    InvalidOrigin,
    /// Tab ID is not registered in the sandbox.
    TabNotFound(u64),
    /// Access attempted across different site origins.
    CrossOriginViolation {
        actor_key: u8,
        target_key: u8,
        kind: AccessKind,
    },
    /// Write attempted to Key 0 (`SharedFontPool` / shared read-only assets).
    ReadOnlyViolation { actor_key: u8, target_key: u8 },
    /// Unprivileged tab attempted to access Key 15 (browser chrome).
    ChromeAccessViolation { actor_key: u8, kind: AccessKind },
    /// Memory growth would exceed either the origin quota or the total sandbox quota.
    QuotaExceeded {
        current_bytes: u64,
        requested_bytes: u64,
        quota_bytes: u64,
    },
    /// No reclaimable PKU key slot is available.
    NoReclaimableKey,
}

/// Configuration for [`PkuTabSandbox`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxConfig {
    /// Default per-origin memory quota in bytes.
    pub default_origin_quota_bytes: u64,
    /// Aggregate memory quota across all sandboxed origins in bytes.
    pub total_sandbox_quota_bytes: u64,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            default_origin_quota_bytes: DEFAULT_ORIGIN_QUOTA_BYTES,
            total_sandbox_quota_bytes: DEFAULT_TOTAL_SANDBOX_QUOTA_BYTES,
        }
    }
}

/// Metadata for a single hardware PKU key slot (`1..=14`) currently assigned to an origin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PkuKeySlot {
    pub key: u8,
    pub origin: SiteOrigin,
    pub generation: u64,
    pub last_used_tick: u64,
    pub mem_bytes: u64,
    pub quota_bytes: u64,
    pub tab_ids: Vec<u64>,
}

/// Details of an origin whose PKU key was reclaimed via LRU eviction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvictedOrigin {
    pub key: u8,
    pub origin: SiteOrigin,
    pub generation: u64,
    pub mem_bytes: u64,
    pub evicted_tabs: Vec<u64>,
}

/// Result of switching execution context to a tab via `WRPKRU` (zero CR3 switches).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchResult {
    pub tab_id: u64,
    pub pku_key: u8,
    pub pkru: u32,
    /// Always `0` in SASOS PKU mode (no CR3 page-table switch performed).
    pub cr3_switches: u64,
    /// Present if the tab's origin had been LRU-evicted and required reclaiming a key.
    pub reclaimed: Option<EvictedOrigin>,
}

/// Summary produced when coordinating sandbox quotas with [`TabSuspender`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaEnforcementReport {
    pub suspended_decisions: Vec<SuspendDecision>,
    pub reclaimed_bytes: u64,
    pub over_quota_origins: Vec<SiteOrigin>,
}

/// Structured telemetry and invariant counters for [`PkuTabSandbox`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxStats {
    pub active_origin_keys: usize,
    pub max_origin_keys: usize,
    pub total_tabs: usize,
    pub active_tab_id: Option<u64>,
    pub active_pku_key: u8,
    pub current_pkru: u32,
    pub pku_switches: u64,
    /// Always `0` — SASOS PKU tab isolation never performs CR3 page-table switches.
    pub cr3_switches: u64,
    pub key_allocations: u64,
    pub lru_reclamations: u64,
    pub cross_origin_blocks: u64,
    pub readonly_blocks: u64,
    pub chrome_blocks: u64,
    pub quota_rejections: u64,
    pub total_mem_bytes: u64,
    pub total_quota_bytes: u64,
}

#[derive(Clone, Debug)]
struct TabBinding {
    tab_id: u64,
    origin: SiteOrigin,
    mem_bytes: u64,
    /// Currently assigned PKU key in `1..=14`, or `None` if its origin was LRU-evicted.
    pku_key: Option<u8>,
}

/// SASOS hardware PKU tab sandbox managing keys `1..=14` for site origins,
/// reserving key `0` for shared RO assets (`SharedFontPool`) and key `15` for chrome.
#[derive(Clone, Debug)]
pub struct PkuTabSandbox {
    config: SandboxConfig,
    /// Fixed table of the 14 origin PKU slots: index `i` corresponds to key `i + 1`.
    slots: [Option<PkuKeySlot>; PKU_ORIGIN_KEY_COUNT],
    /// All registered tabs (including tabs whose origin key was LRU-evicted).
    tabs: Vec<TabBinding>,
    /// Per-origin custom quota overrides (`(origin, quota_bytes)`).
    origin_quotas: Vec<(SiteOrigin, u64)>,
    /// Monotonic logical clock for LRU tracking.
    tick: u64,
    /// Monotonic generation counter for PKU key assignments.
    next_generation: u64,
    /// Currently active tab (None when executing in browser chrome).
    active_tab_id: Option<u64>,
    /// Currently active hardware PKU key (`PKU_KEY_CHROME` or `1..=14`).
    active_pku_key: u8,
    /// Current emulated/shadowed hardware PKRU register value.
    current_pkru: u32,
    /// Telemetry counters.
    pku_switches: u64,
    key_allocations: u64,
    lru_reclamations: u64,
    cross_origin_blocks: u64,
    readonly_blocks: u64,
    chrome_blocks: u64,
    quota_rejections: u64,
}

impl Default for PkuTabSandbox {
    fn default() -> Self {
        Self::new(SandboxConfig::default())
    }
}

impl PkuTabSandbox {
    /// Creates a new SASOS PKU tab sandbox starting in browser chrome context (Key 15).
    pub fn new(config: SandboxConfig) -> Self {
        Self {
            config,
            slots: core::array::from_fn(|_| None),
            tabs: Vec::new(),
            origin_quotas: Vec::new(),
            tick: 0,
            next_generation: 1,
            active_tab_id: None,
            active_pku_key: PKU_KEY_CHROME,
            current_pkru: pkru_for_chrome(),
            pku_switches: 0,
            key_allocations: 0,
            lru_reclamations: 0,
            cross_origin_blocks: 0,
            readonly_blocks: 0,
            chrome_blocks: 0,
            quota_rejections: 0,
        }
    }

    /// Returns the sandbox configuration.
    #[inline]
    pub const fn config(&self) -> SandboxConfig {
        self.config
    }

    /// Returns the current hardware PKRU register value.
    #[inline]
    pub const fn current_pkru(&self) -> u32 {
        self.current_pkru
    }

    /// Returns the currently active PKU key (`1..=14` for a tab, `15` for chrome).
    #[inline]
    pub const fn active_pku_key(&self) -> u8 {
        self.active_pku_key
    }

    /// Looks up the PKU key slot for hardware key `key` (`1..=14`).
    pub fn slot(&self, key: u8) -> Option<&PkuKeySlot> {
        if !(PKU_KEY_FIRST_ORIGIN..=PKU_KEY_LAST_ORIGIN).contains(&key) {
            return None;
        }
        self.slots[(key - PKU_KEY_FIRST_ORIGIN) as usize].as_ref()
    }

    /// Looks up the PKU key currently assigned to `origin`, if resident.
    pub fn key_for_origin(&self, origin: &SiteOrigin) -> Option<u8> {
        self.slots
            .iter()
            .flatten()
            .find(|s| &s.origin == origin)
            .map(|s| s.key)
    }

    /// Looks up the PKU key currently assigned to `tab_id`, if resident.
    pub fn key_for_tab(&self, tab_id: u64) -> Option<u8> {
        self.tabs
            .iter()
            .find(|t| t.tab_id == tab_id)
            .and_then(|t| t.pku_key)
    }

    /// Returns the effective memory quota for `origin`.
    pub fn origin_quota(&self, origin: &SiteOrigin) -> u64 {
        self.origin_quotas
            .iter()
            .find(|(o, _)| o == origin)
            .map(|(_, q)| *q)
            .unwrap_or(self.config.default_origin_quota_bytes)
    }

    /// Sets an explicit memory quota for `origin`, updating its live slot if resident.
    pub fn set_origin_quota(&mut self, origin: SiteOrigin, quota_bytes: u64) {
        if let Some((_, q)) = self.origin_quotas.iter_mut().find(|(o, _)| o == &origin) {
            *q = quota_bytes;
        } else {
            self.origin_quotas.push((origin.clone(), quota_bytes));
        }
        if let Some(slot) = self.slots.iter_mut().flatten().find(|s| s.origin == origin) {
            slot.quota_bytes = quota_bytes;
        }
    }

    /// Returns total memory tracked across all registered tabs (resident + evicted).
    pub fn total_mem_bytes(&self) -> u64 {
        self.tabs
            .iter()
            .fold(0u64, |acc, t| acc.saturating_add(t.mem_bytes))
    }

    /// Returns total memory currently tracked for `origin` across all its tabs.
    pub fn origin_mem_bytes(&self, origin: &SiteOrigin) -> u64 {
        self.tabs
            .iter()
            .filter(|t| &t.origin == origin)
            .fold(0u64, |acc, t| acc.saturating_add(t.mem_bytes))
    }

    /// Assigns `tab_id` to `origin` with `initial_mem_bytes`, allocating or reusing a
    /// hardware PKU key in `1..=14` (with LRU reclamation if all 14 keys are occupied).
    ///
    /// Returns `(assigned_pku_key, optional_evicted_origin)`.
    pub fn assign_tab(
        &mut self,
        tab_id: u64,
        origin: SiteOrigin,
        initial_mem_bytes: u64,
    ) -> Result<(u8, Option<EvictedOrigin>), SandboxError> {
        // Check quotas before mutating state.
        let existing_tab_mem = self
            .tabs
            .iter()
            .find(|t| t.tab_id == tab_id)
            .map(|t| (t.origin.clone(), t.mem_bytes));

        let cur_origin_mem = self.origin_mem_bytes(&origin);
        let prev_in_same_origin = existing_tab_mem
            .as_ref()
            .filter(|(o, _)| o == &origin)
            .map(|(_, m)| *m)
            .unwrap_or(0);
        let new_origin_mem = cur_origin_mem
            .saturating_sub(prev_in_same_origin)
            .saturating_add(initial_mem_bytes);
        let origin_quota = self.origin_quota(&origin);
        if new_origin_mem > origin_quota && new_origin_mem > cur_origin_mem {
            self.quota_rejections += 1;
            return Err(SandboxError::QuotaExceeded {
                current_bytes: cur_origin_mem,
                requested_bytes: new_origin_mem,
                quota_bytes: origin_quota,
            });
        }

        let cur_total_mem = self.total_mem_bytes();
        let prev_total_contrib = existing_tab_mem.as_ref().map(|(_, m)| *m).unwrap_or(0);
        let new_total_mem = cur_total_mem
            .saturating_sub(prev_total_contrib)
            .saturating_add(initial_mem_bytes);
        if new_total_mem > self.config.total_sandbox_quota_bytes && new_total_mem > cur_total_mem {
            self.quota_rejections += 1;
            return Err(SandboxError::QuotaExceeded {
                current_bytes: cur_total_mem,
                requested_bytes: new_total_mem,
                quota_bytes: self.config.total_sandbox_quota_bytes,
            });
        }

        // If the tab already existed under a different origin, detach it first.
        if existing_tab_mem.is_some() {
            let _ = self.remove_tab(tab_id);
        }

        let (key, evicted) = self.ensure_origin_key(&origin)?;
        let slot_idx = (key - PKU_KEY_FIRST_ORIGIN) as usize;

        self.tabs.push(TabBinding {
            tab_id,
            origin: origin.clone(),
            mem_bytes: initial_mem_bytes,
            pku_key: Some(key),
        });

        let updated_origin_mem = self.origin_mem_bytes(&origin);
        self.tick += 1;
        let now_tick = self.tick;
        if let Some(slot) = &mut self.slots[slot_idx] {
            if !slot.tab_ids.contains(&tab_id) {
                slot.tab_ids.push(tab_id);
            }
            slot.mem_bytes = updated_origin_mem;
            slot.last_used_tick = now_tick;
        }

        Ok((key, evicted))
    }

    /// Convenience wrapper that parses `url_or_origin` before calling [`Self::assign_tab`].
    pub fn assign_tab_url(
        &mut self,
        tab_id: u64,
        url_or_origin: &str,
        initial_mem_bytes: u64,
    ) -> Result<(u8, Option<EvictedOrigin>), SandboxError> {
        let origin = SiteOrigin::parse(url_or_origin)?;
        self.assign_tab(tab_id, origin, initial_mem_bytes)
    }

    /// Switches the active hardware PKRU domain to `tab_id` with **zero CR3 switches**.
    ///
    /// If `tab_id`'s origin was previously LRU-evicted, transparently re-allocates a PKU
    /// key (reclaiming the current LRU inactive origin if needed).
    pub fn switch_to_tab(&mut self, tab_id: u64) -> Result<SwitchResult, SandboxError> {
        let tab_idx = self
            .tabs
            .iter()
            .position(|t| t.tab_id == tab_id)
            .ok_or(SandboxError::TabNotFound(tab_id))?;

        let origin = self.tabs[tab_idx].origin.clone();
        let (key, reclaimed) = match self.tabs[tab_idx].pku_key {
            Some(k) => (k, None),
            None => self.ensure_origin_key(&origin)?,
        };

        // Ensure all tabs of this origin reflect the active key.
        let mut origin_tabs = Vec::new();
        for t in &mut self.tabs {
            if t.origin == origin {
                t.pku_key = Some(key);
                origin_tabs.push(t.tab_id);
            }
        }
        let origin_mem = self.origin_mem_bytes(&origin);
        self.tick += 1;
        let now_tick = self.tick;
        let slot_idx = (key - PKU_KEY_FIRST_ORIGIN) as usize;
        if let Some(slot) = &mut self.slots[slot_idx] {
            slot.last_used_tick = now_tick;
            slot.mem_bytes = origin_mem;
            slot.tab_ids = origin_tabs;
        }

        let pkru = pkru_for_origin_key(key);
        self.active_tab_id = Some(tab_id);
        self.active_pku_key = key;
        self.current_pkru = pkru;
        self.pku_switches += 1;

        Ok(SwitchResult {
            tab_id,
            pku_key: key,
            pkru,
            cr3_switches: 0,
            reclaimed,
        })
    }

    /// Switches the active hardware PKRU domain to privileged browser chrome (Key 15)
    /// with **zero CR3 switches**.
    pub fn switch_to_chrome(&mut self) -> u32 {
        let pkru = pkru_for_chrome();
        self.active_tab_id = None;
        self.active_pku_key = PKU_KEY_CHROME;
        self.current_pkru = pkru;
        self.pku_switches += 1;
        pkru
    }

    /// Removes `tab_id` from the sandbox, releasing its origin's PKU key slot if no
    /// other tabs remain in that origin.
    pub fn remove_tab(&mut self, tab_id: u64) -> bool {
        let Some(pos) = self.tabs.iter().position(|t| t.tab_id == tab_id) else {
            return false;
        };
        let removed = self.tabs.swap_remove(pos);

        if self.active_tab_id == Some(tab_id) {
            self.switch_to_chrome();
        }

        if let Some(key) = removed.pku_key {
            let slot_idx = (key - PKU_KEY_FIRST_ORIGIN) as usize;
            let remaining_mem = self.origin_mem_bytes(&removed.origin);
            let mut empty = false;
            if let Some(slot) = &mut self.slots[slot_idx] {
                slot.tab_ids.retain(|&id| id != tab_id);
                slot.mem_bytes = remaining_mem;
                empty = slot.tab_ids.is_empty();
            }
            if empty {
                self.slots[slot_idx] = None;
            }
        }
        true
    }

    /// Verifies whether the currently active PKRU domain may perform `kind` access
    /// against pages tagged with hardware key `target_key` (`0..=15`).
    pub fn check_access(&mut self, target_key: u8, kind: AccessKind) -> Result<(), SandboxError> {
        let actor_key = self.active_pku_key;
        let allowed = match kind {
            AccessKind::Read => pkru_allows_read(self.current_pkru, target_key),
            AccessKind::Write => pkru_allows_write(self.current_pkru, target_key),
        };
        if allowed {
            return Ok(());
        }

        if target_key == PKU_KEY_SHARED_RO {
            self.readonly_blocks += 1;
            return Err(SandboxError::ReadOnlyViolation {
                actor_key,
                target_key,
            });
        }
        if target_key == PKU_KEY_CHROME {
            self.chrome_blocks += 1;
            return Err(SandboxError::ChromeAccessViolation { actor_key, kind });
        }

        self.cross_origin_blocks += 1;
        Err(SandboxError::CrossOriginViolation {
            actor_key,
            target_key,
            kind,
        })
    }

    /// Updates `tab_id`'s live memory footprint, enforcing per-origin and total sandbox quotas.
    ///
    /// Shrinking memory always succeeds; growing memory beyond quota fails with
    /// [`SandboxError::QuotaExceeded`] and leaves state unchanged.
    pub fn update_tab_memory(
        &mut self,
        tab_id: u64,
        new_mem_bytes: u64,
    ) -> Result<(), SandboxError> {
        let idx = self
            .tabs
            .iter()
            .position(|t| t.tab_id == tab_id)
            .ok_or(SandboxError::TabNotFound(tab_id))?;

        let old_mem = self.tabs[idx].mem_bytes;
        let origin = self.tabs[idx].origin.clone();
        let pku_key = self.tabs[idx].pku_key;

        if new_mem_bytes > old_mem {
            let delta = new_mem_bytes - old_mem;
            let cur_origin_mem = self.origin_mem_bytes(&origin);
            let req_origin_mem = cur_origin_mem.saturating_add(delta);
            let origin_quota = self.origin_quota(&origin);
            if req_origin_mem > origin_quota {
                self.quota_rejections += 1;
                return Err(SandboxError::QuotaExceeded {
                    current_bytes: cur_origin_mem,
                    requested_bytes: req_origin_mem,
                    quota_bytes: origin_quota,
                });
            }

            let cur_total = self.total_mem_bytes();
            let req_total = cur_total.saturating_add(delta);
            if req_total > self.config.total_sandbox_quota_bytes {
                self.quota_rejections += 1;
                return Err(SandboxError::QuotaExceeded {
                    current_bytes: cur_total,
                    requested_bytes: req_total,
                    quota_bytes: self.config.total_sandbox_quota_bytes,
                });
            }
        }

        self.tabs[idx].mem_bytes = new_mem_bytes;
        if let Some(key) = pku_key {
            let slot_idx = (key - PKU_KEY_FIRST_ORIGIN) as usize;
            let updated_origin_mem = self.origin_mem_bytes(&origin);
            if let Some(slot) = &mut self.slots[slot_idx] {
                slot.mem_bytes = updated_origin_mem;
            }
        }
        Ok(())
    }

    /// Coordinates per-origin memory accounting with [`TabSuspender`].
    ///
    /// 1. Syncs each sandboxed tab's current memory into `suspender`.
    /// 2. Evaluates `suspender.evaluate(now_ms)` for idle-timeout and memory-budget suspensions.
    /// 3. Applies every [`SuspendDecision`] back into the sandbox's per-tab and per-origin
    ///    memory accounting, and reports any origins still exceeding their per-origin quota.
    pub fn coordinate_with_suspender(
        &mut self,
        suspender: &mut TabSuspender,
        now_ms: u64,
    ) -> QuotaEnforcementReport {
        for tab in &self.tabs {
            let _ = suspender.set_mem_bytes(tab.tab_id, tab.mem_bytes);
        }

        let decisions = suspender.evaluate(now_ms);
        let mut total_reclaimed = 0u64;

        for decision in &decisions {
            total_reclaimed = total_reclaimed.saturating_add(decision.reclaimed_bytes);
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.tab_id == decision.tab_id) {
                tab.mem_bytes = tab.mem_bytes.saturating_sub(decision.reclaimed_bytes);
            }
        }

        // Refresh resident slot memory sums and collect any over-quota origins.
        let mut over_quota_origins = Vec::new();
        for slot_idx in 0..PKU_ORIGIN_KEY_COUNT {
            if let Some(origin) = self.slots[slot_idx].as_ref().map(|s| s.origin.clone()) {
                let mem = self.origin_mem_bytes(&origin);
                let quota = self.origin_quota(&origin);
                if let Some(slot) = &mut self.slots[slot_idx] {
                    slot.mem_bytes = mem;
                    slot.quota_bytes = quota;
                }
                if mem > quota {
                    over_quota_origins.push(origin);
                }
            }
        }

        QuotaEnforcementReport {
            suspended_decisions: decisions,
            reclaimed_bytes: total_reclaimed,
            over_quota_origins,
        }
    }

    /// Returns a structured snapshot of sandbox telemetry and invariants.
    pub fn stats(&self) -> SandboxStats {
        let active_origin_keys = self.slots.iter().filter(|s| s.is_some()).count();
        SandboxStats {
            active_origin_keys,
            max_origin_keys: PKU_ORIGIN_KEY_COUNT,
            total_tabs: self.tabs.len(),
            active_tab_id: self.active_tab_id,
            active_pku_key: self.active_pku_key,
            current_pkru: self.current_pkru,
            pku_switches: self.pku_switches,
            cr3_switches: 0,
            key_allocations: self.key_allocations,
            lru_reclamations: self.lru_reclamations,
            cross_origin_blocks: self.cross_origin_blocks,
            readonly_blocks: self.readonly_blocks,
            chrome_blocks: self.chrome_blocks,
            quota_rejections: self.quota_rejections,
            total_mem_bytes: self.total_mem_bytes(),
            total_quota_bytes: self.config.total_sandbox_quota_bytes,
        }
    }

    /// Ensures `origin` has a hardware PKU key in `1..=14`, reclaiming the LRU
    /// inactive origin if all 14 keys are occupied.
    fn ensure_origin_key(
        &mut self,
        origin: &SiteOrigin,
    ) -> Result<(u8, Option<EvictedOrigin>), SandboxError> {
        if let Some(existing_key) = self.key_for_origin(origin) {
            self.tick += 1;
            let idx = (existing_key - PKU_KEY_FIRST_ORIGIN) as usize;
            if let Some(slot) = &mut self.slots[idx] {
                slot.last_used_tick = self.tick;
            }
            return Ok((existing_key, None));
        }

        // Fast path: find an unoccupied key in 1..=14.
        if let Some(free_idx) = self.slots.iter().position(|s| s.is_none()) {
            let key = PKU_KEY_FIRST_ORIGIN + free_idx as u8;
            self.install_slot(free_idx, key, origin);
            return Ok((key, None));
        }

        // Slow path: all 14 origin keys are busy — reclaim the LRU inactive origin.
        let active_key = self.active_pku_key;
        let victim_idx = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| {
                let s = slot.as_ref()?;
                if s.key == active_key {
                    return None;
                }
                Some((idx, s.last_used_tick, s.key))
            })
            .min_by_key(|&(_, tick, key)| (tick, key))
            .map(|(idx, _, _)| idx)
            .ok_or(SandboxError::NoReclaimableKey)?;

        let victim = self.slots[victim_idx].take().unwrap();
        let key = victim.key;
        let evicted_tabs = victim.tab_ids.clone();

        // Detach the hardware key from all tabs belonging to the evicted origin.
        for t in &mut self.tabs {
            if t.origin == victim.origin {
                t.pku_key = None;
            }
        }

        self.lru_reclamations += 1;
        let evicted = EvictedOrigin {
            key,
            origin: victim.origin,
            generation: victim.generation,
            mem_bytes: victim.mem_bytes,
            evicted_tabs,
        };

        self.install_slot(victim_idx, key, origin);
        Ok((key, Some(evicted)))
    }

    fn install_slot(&mut self, slot_idx: usize, key: u8, origin: &SiteOrigin) {
        self.tick += 1;
        let gen = self.next_generation;
        self.next_generation += 1;
        self.key_allocations += 1;
        let quota = self.origin_quota(origin);
        let mem = self.origin_mem_bytes(origin);
        let tab_ids: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| &t.origin == origin)
            .map(|t| t.tab_id)
            .collect();

        self.slots[slot_idx] = Some(PkuKeySlot {
            key,
            origin: origin.clone(),
            generation: gen,
            last_used_tick: self.tick,
            mem_bytes: mem,
            quota_bytes: quota,
            tab_ids,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tab_suspend::{SuspendReason, TabRecord};

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn parses_and_canonicalizes_site_origins() {
        let a = SiteOrigin::parse("HTTPS://Example.COM/watch?v=123").unwrap();
        assert_eq!(a.scheme, "https");
        assert_eq!(a.host, "example.com");
        assert_eq!(a.port, 443);
        assert_eq!(a.canonical(), "https://example.com:443");

        let b = SiteOrigin::parse("https://example.com:443/other").unwrap();
        assert_eq!(a, b);

        let c = SiteOrigin::parse("http://localhost:8080/app").unwrap();
        assert_eq!(c.canonical(), "http://localhost:8080");

        let ipv6 = SiteOrigin::parse("https://[::1]:8443/api").unwrap();
        assert_eq!(ipv6.canonical(), "https://[::1]:8443");

        assert_eq!(SiteOrigin::parse("not-a-url"), Err(SandboxError::InvalidOrigin));
        assert_eq!(SiteOrigin::parse("://missing-scheme"), Err(SandboxError::InvalidOrigin));
        assert_eq!(SiteOrigin::parse("https:///no-host"), Err(SandboxError::InvalidOrigin));
    }

    #[test]
    fn enforces_strict_cross_origin_ro_and_chrome_isolation_with_zero_cr3() {
        let mut sb = PkuTabSandbox::default();
        let (k1, ev1) = sb
            .assign_tab_url(1, "https://alpha.example/home", 16 * MIB)
            .unwrap();
        let (k2, ev2) = sb
            .assign_tab_url(2, "https://beta.example/app", 24 * MIB)
            .unwrap();
        let (k3, ev3) = sb
            .assign_tab_url(3, "https://alpha.example/settings", 8 * MIB)
            .unwrap();

        assert!(ev1.is_none() && ev2.is_none() && ev3.is_none());
        assert_eq!(k1, k3, "same-origin tabs must share one PKU key");
        assert_ne!(k1, k2, "cross-origin tabs must receive distinct PKU keys");
        assert!((PKU_KEY_FIRST_ORIGIN..=PKU_KEY_LAST_ORIGIN).contains(&k1));
        assert!((PKU_KEY_FIRST_ORIGIN..=PKU_KEY_LAST_ORIGIN).contains(&k2));

        // Switch to tab 1 (alpha.example).
        let sw1 = sb.switch_to_tab(1).unwrap();
        assert_eq!(sw1.pku_key, k1);
        assert_eq!(sw1.cr3_switches, 0);

        // Own origin RW allowed; Key 0 (SharedFontPool) RO allowed, write blocked.
        assert_eq!(sb.check_access(k1, AccessKind::Read), Ok(()));
        assert_eq!(sb.check_access(k1, AccessKind::Write), Ok(()));
        assert_eq!(sb.check_access(PKU_KEY_SHARED_RO, AccessKind::Read), Ok(()));
        assert_eq!(
            sb.check_access(PKU_KEY_SHARED_RO, AccessKind::Write),
            Err(SandboxError::ReadOnlyViolation {
                actor_key: k1,
                target_key: PKU_KEY_SHARED_RO,
            })
        );

        // Cross-origin access to beta.example (k2) blocked for both Read and Write.
        assert_eq!(
            sb.check_access(k2, AccessKind::Read),
            Err(SandboxError::CrossOriginViolation {
                actor_key: k1,
                target_key: k2,
                kind: AccessKind::Read,
            })
        );
        assert_eq!(
            sb.check_access(k2, AccessKind::Write),
            Err(SandboxError::CrossOriginViolation {
                actor_key: k1,
                target_key: k2,
                kind: AccessKind::Write,
            })
        );

        // Browser chrome (Key 15) blocked from tab context.
        assert_eq!(
            sb.check_access(PKU_KEY_CHROME, AccessKind::Read),
            Err(SandboxError::ChromeAccessViolation {
                actor_key: k1,
                kind: AccessKind::Read,
            })
        );

        // Switch to browser chrome: Key 15 RW, Key 0 RO, origin keys denied.
        let chrome_pkru = sb.switch_to_chrome();
        assert!(pkru_allows_read(chrome_pkru, PKU_KEY_CHROME));
        assert!(pkru_allows_write(chrome_pkru, PKU_KEY_CHROME));
        assert!(pkru_allows_read(chrome_pkru, PKU_KEY_SHARED_RO));
        assert!(!pkru_allows_write(chrome_pkru, PKU_KEY_SHARED_RO));
        assert_eq!(sb.check_access(PKU_KEY_CHROME, AccessKind::Write), Ok(()));
        assert_eq!(
            sb.check_access(k1, AccessKind::Read),
            Err(SandboxError::CrossOriginViolation {
                actor_key: PKU_KEY_CHROME,
                target_key: k1,
                kind: AccessKind::Read,
            })
        );

        let stats = sb.stats();
        assert_eq!(stats.cr3_switches, 0, "SASOS PKU must perform zero CR3 switches");
        assert_eq!(stats.pku_switches, 2);
        assert_eq!(stats.cross_origin_blocks, 3);
        assert_eq!(stats.readonly_blocks, 1);
        assert_eq!(stats.chrome_blocks, 1);
        assert_eq!(stats.active_origin_keys, 2);
        assert_eq!(stats.total_tabs, 3);
    }

    #[test]
    fn reclaims_lru_pku_key_when_more_than_14_origins_are_active() {
        let mut sb = PkuTabSandbox::default();

        // Populate all 14 origin keys (tabs 1..=14).
        for id in 1..=14u64 {
            let url = format!("https://site{}.example/", id);
            let (key, evicted) = sb.assign_tab_url(id, &url, 4 * MIB).unwrap();
            assert_eq!(key, id as u8);
            assert!(evicted.is_none());
        }
        assert_eq!(sb.stats().active_origin_keys, 14);

        // Activate tab 1 so key 1 becomes MRU & active (protected from eviction).
        let sw1 = sb.switch_to_tab(1).unwrap();
        assert_eq!(sw1.pku_key, 1);
        assert!(sw1.reclaimed.is_none());

        // Assign 15th distinct origin -> must reclaim key 2 (LRU inactive origin).
        let (k15, ev15) = sb
            .assign_tab_url(15, "https://site15.example/", 4 * MIB)
            .unwrap();
        let ev15 = ev15.expect("15th distinct origin must trigger LRU reclamation");
        assert_eq!(ev15.key, 2);
        assert_eq!(ev15.origin.canonical(), "https://site2.example:443");
        assert_eq!(ev15.evicted_tabs, alloc::vec![2]);
        assert_eq!(k15, 2);
        assert_eq!(sb.key_for_tab(2), None);
        assert_eq!(sb.key_for_tab(15), Some(2));

        // Now switch back to evicted tab 2 -> transparently reclaims key 3 (next LRU).
        let sw2 = sb.switch_to_tab(2).unwrap();
        assert_eq!(sw2.cr3_switches, 0);
        let ev2 = sw2
            .reclaimed
            .expect("switching to evicted tab must reclaim another LRU key");
        assert_eq!(ev2.key, 3);
        assert_eq!(ev2.origin.canonical(), "https://site3.example:443");
        assert_eq!(sw2.pku_key, 3);
        assert_eq!(sb.key_for_tab(2), Some(3));
        assert_eq!(sb.key_for_tab(3), None);

        let stats = sb.stats();
        assert_eq!(stats.lru_reclamations, 2);
        assert_eq!(stats.active_origin_keys, 14);
        assert_eq!(stats.total_tabs, 15);
        assert_eq!(stats.cr3_switches, 0);
    }

    #[test]
    fn enforces_per_origin_and_total_quotas_and_coordinates_with_tab_suspender() {
        let mut sb = PkuTabSandbox::new(SandboxConfig {
            default_origin_quota_bytes: 100 * MIB,
            total_sandbox_quota_bytes: 200 * MIB,
        });

        sb.assign_tab_url(1, "https://heavy.example/a", 60 * MIB)
            .unwrap();
        sb.assign_tab_url(2, "https://heavy.example/b", 30 * MIB)
            .unwrap();
        // Trying to grow tab 2 to 50 MiB pushes heavy.example to 110 MiB > 100 MiB quota.
        let err = sb.update_tab_memory(2, 50 * MIB).unwrap_err();
        assert_eq!(
            err,
            SandboxError::QuotaExceeded {
                current_bytes: 90 * MIB,
                requested_bytes: 110 * MIB,
                quota_bytes: 100 * MIB,
            }
        );
        assert_eq!(sb.stats().quota_rejections, 1);

        // Add another origin within total quota (90 + 80 = 170 <= 200 MiB).
        sb.assign_tab_url(3, "https://other.example/", 80 * MIB)
            .unwrap();
        // Shrinking always succeeds even if quotas change.
        sb.update_tab_memory(1, 50 * MIB).unwrap();
        assert_eq!(sb.total_mem_bytes(), 160 * MIB);

        // Coordinate with TabSuspender: total budget 100 MiB, tab 1 active, tabs 2 & 3 bg.
        let mut suspender = TabSuspender::new(60_000, 100 * MIB);
        suspender.upsert_tab(TabRecord::active(1, 50_000, 50 * MIB));
        suspender.upsert_tab(TabRecord::background(2, 10_000, 30 * MIB)); // oldest bg
        suspender.upsert_tab(TabRecord::background(3, 30_000, 80 * MIB)); // newer bg

        let report = sb.coordinate_with_suspender(&mut suspender, 50_000);
        // Total 160 MiB > 100 MiB budget -> suspends tab 2 (30 MiB) then tab 3 (80 MiB).
        assert_eq!(report.suspended_decisions.len(), 2);
        assert_eq!(report.suspended_decisions[0].tab_id, 2);
        assert_eq!(
            report.suspended_decisions[0].reason,
            SuspendReason::MemoryBudget
        );
        assert_eq!(report.suspended_decisions[1].tab_id, 3);
        assert_eq!(report.reclaimed_bytes, 110 * MIB);
        assert!(report.over_quota_origins.is_empty());
        assert_eq!(sb.total_mem_bytes(), 50 * MIB);

        let heavy = SiteOrigin::parse("https://heavy.example").unwrap();
        assert_eq!(sb.origin_mem_bytes(&heavy), 50 * MIB);
    }

    #[test]
    fn removing_active_tab_returns_to_chrome_and_frees_unused_pku_key() {
        let mut sb = PkuTabSandbox::default();
        let (k1, _) = sb.assign_tab_url(10, "https://ephemeral.example/", 8 * MIB).unwrap();
        let sw = sb.switch_to_tab(10).unwrap();
        assert_eq!(sw.pku_key, k1);
        assert_eq!(sb.active_pku_key(), k1);
        assert!(sb.slot(k1).is_some());

        assert!(sb.remove_tab(10));
        assert!(!sb.remove_tab(10));
        assert_eq!(sb.active_pku_key(), PKU_KEY_CHROME);
        assert!(sb.slot(k1).is_none());
        assert_eq!(sb.stats().active_origin_keys, 0);
        assert_eq!(sb.stats().total_tabs, 0);
        assert_eq!(sb.stats().cr3_switches, 0);
    }
}
