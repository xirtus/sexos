// SPDX-License-Identifier: GPL-3.0-only
//! Live Zero-Reboot Hotswap Dashboard for SexOS Settings.
//!
//! Pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero external dependencies,
//! and pure integer arithmetic (`+soft-float`-safe).
//!
//! Tracks live zero-reboot server `hotswap` generations, kernel `SXKC` epochs,
//! active/staged A/B `Reboot` slots, `< 4_000 us` server quiesce SLA badges,
//! `< 50_000 us` kernel `SXKC` quiesce SLA badges, automatic rollback transitions,
//! a bounded 32-entry history ring buffer, and canonical SexOS UI summary lines.

#![forbid(unsafe_code)]
#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Maximum server quiesce latency (strictly less than 4_000 us / 4 ms) for a green badge.
pub const SERVER_QUIESCE_BUDGET_US: u64 = 4_000;

/// Maximum kernel `SXKC` quiesce latency (strictly less than 50_000 us / 50 ms) for a green badge.
pub const KERNEL_SXKC_BUDGET_US: u64 = 50_000;

/// Maximum number of entries retained in the bounded hotswap history ring buffer.
pub const HISTORY_CAPACITY: usize = 32;

/// Canonical SexOS `boot_dag` core servers displayed by default on the dashboard.
pub const CORE_SERVER_NAMES: [&str; 7] = [
    "collar",
    "sexdrive",
    "sexfiles",
    "sexnet",
    "sexbell",
    "sexdisplay",
    "silk-shell",
];

/// Active or staged A/B system boot slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootSlot {
    SlotA,
    SlotB,
}

impl BootSlot {
    /// Canonical short label for UI display.
    pub const fn label(self) -> &'static str {
        match self {
            BootSlot::SlotA => "Slot A",
            BootSlot::SlotB => "Slot B",
        }
    }

    /// Returns the alternate boot slot.
    pub const fn alternate(self) -> Self {
        match self {
            BootSlot::SlotA => BootSlot::SlotB,
            BootSlot::SlotB => BootSlot::SlotA,
        }
    }
}

/// Live health and hotswap lifecycle state of a SexOS server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerHotswapStatus {
    Healthy,
    Quiescing,
    CanarySoaking,
    RolledBack,
}

impl ServerHotswapStatus {
    /// Canonical UI status label.
    pub const fn label(self) -> &'static str {
        match self {
            ServerHotswapStatus::Healthy => "Healthy",
            ServerHotswapStatus::Quiescing => "Quiescing",
            ServerHotswapStatus::CanarySoaking => "Canary Soaking",
            ServerHotswapStatus::RolledBack => "Rolled Back",
        }
    }
}

/// SLA badge derived from pure integer microsecond quiesce telemetry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuiesceBadge {
    /// No quiesce recorded yet.
    Idle,
    /// Strictly below the target microsecond SLA budget.
    WithinBudget,
    /// Met or exceeded the target microsecond SLA budget.
    OverBudget,
}

impl QuiesceBadge {
    /// Evaluates the `< 4_000 us` server quiesce SLA badge.
    pub const fn for_server(quiesce_us: u64, total_hotswaps: u64) -> Self {
        if total_hotswaps == 0 && quiesce_us == 0 {
            QuiesceBadge::Idle
        } else if quiesce_us < SERVER_QUIESCE_BUDGET_US {
            QuiesceBadge::WithinBudget
        } else {
            QuiesceBadge::OverBudget
        }
    }

    /// Evaluates the `< 50_000 us` kernel `SXKC` quiesce SLA badge.
    pub const fn for_kernel(quiesce_us: u64, kernel_epoch: u64) -> Self {
        if kernel_epoch <= 1 && quiesce_us == 0 {
            QuiesceBadge::Idle
        } else if quiesce_us < KERNEL_SXKC_BUDGET_US {
            QuiesceBadge::WithinBudget
        } else {
            QuiesceBadge::OverBudget
        }
    }

    /// Canonical UI badge label.
    pub const fn label(self) -> &'static str {
        match self {
            QuiesceBadge::Idle => "IDLE",
            QuiesceBadge::WithinBudget => "PASS",
            QuiesceBadge::OverBudget => "OVER_BUDGET",
        }
    }
}

/// Per-server row tracked by the Live Zero-Reboot Hotswap Dashboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerHotswapRow {
    pub service_name: String,
    pub generation: u64,
    pub last_quiesce_us: u64,
    pub total_hotswaps: u64,
    pub status: ServerHotswapStatus,
    pub rollback_available: bool,
    previous_generation: Option<u64>,
}

impl ServerHotswapRow {
    /// Creates a healthy baseline server row at generation 1.
    pub fn new(service_name: &str) -> Self {
        Self {
            service_name: service_name.to_string(),
            generation: 1,
            last_quiesce_us: 0,
            total_hotswaps: 0,
            status: ServerHotswapStatus::Healthy,
            rollback_available: false,
            previous_generation: None,
        }
    }

    /// Returns the `< 4_000 us` quiesce SLA badge for this server.
    pub fn quiesce_badge(&self) -> QuiesceBadge {
        QuiesceBadge::for_server(self.last_quiesce_us, self.total_hotswaps)
    }
}

/// Kind of event recorded in the bounded hotswap history ring buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryEventKind {
    ServerHotswap,
    KernelSxkcHotswap,
    CanaryCheck,
    InstantRollback,
    AutoRollback,
    StageRebootSlot,
}

impl HistoryEventKind {
    /// Canonical UI label for history lines.
    pub const fn label(self) -> &'static str {
        match self {
            HistoryEventKind::ServerHotswap => "server-hotswap",
            HistoryEventKind::KernelSxkcHotswap => "kernel-sxkc-hotswap",
            HistoryEventKind::CanaryCheck => "canary-check",
            HistoryEventKind::InstantRollback => "instant-rollback",
            HistoryEventKind::AutoRollback => "auto-rollback",
            HistoryEventKind::StageRebootSlot => "stage-reboot-slot",
        }
    }
}

/// One immutable record stored in the bounded 32-entry history ring buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotswapHistoryEntry {
    pub sequence: u64,
    pub timestamp_secs: u64,
    pub kind: HistoryEventKind,
    pub target: String,
    pub generation_or_epoch: u64,
    pub quiesce_us: u64,
    pub badge: QuiesceBadge,
    pub note: String,
}

/// Fixed-capacity ring buffer storing the most recent `HISTORY_CAPACITY` (32) entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotswapHistoryRing {
    entries: Vec<HotswapHistoryEntry>,
    write_idx: usize,
    total_recorded: u64,
}

impl HotswapHistoryRing {
    /// Creates an empty bounded history ring buffer.
    pub fn new() -> Self {
        Self {
            entries: Vec::with_capacity(HISTORY_CAPACITY),
            write_idx: 0,
            total_recorded: 0,
        }
    }

    /// Pushes an entry into the ring buffer, pruning the oldest entry when full.
    pub fn push(&mut self, mut entry: HotswapHistoryEntry) {
        self.total_recorded = self.total_recorded.saturating_add(1);
        entry.sequence = self.total_recorded;
        if self.entries.len() < HISTORY_CAPACITY {
            self.entries.push(entry);
            self.write_idx = self.entries.len() % HISTORY_CAPACITY;
        } else {
            self.entries[self.write_idx] = entry;
            self.write_idx = (self.write_idx + 1) % HISTORY_CAPACITY;
        }
    }

    /// Number of entries currently retained (`0..=HISTORY_CAPACITY`).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no history entries have been recorded.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Total number of entries recorded over the lifetime of this ring buffer.
    pub fn total_recorded(&self) -> u64 {
        self.total_recorded
    }

    /// Returns entries in chronological order (oldest retained -> newest retained).
    pub fn ordered(&self) -> Vec<HotswapHistoryEntry> {
        let count = self.entries.len();
        if count == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(count);
        if count < HISTORY_CAPACITY {
            for item in &self.entries {
                out.push(item.clone());
            }
        } else {
            for offset in 0..HISTORY_CAPACITY {
                let idx = (self.write_idx + offset) % HISTORY_CAPACITY;
                out.push(self.entries[idx].clone());
            }
        }
        out
    }

    /// Returns the most recently recorded entry, if any.
    pub fn latest(&self) -> Option<&HotswapHistoryEntry> {
        if self.entries.is_empty() {
            return None;
        }
        let idx = if self.entries.len() < HISTORY_CAPACITY {
            self.entries.len() - 1
        } else if self.write_idx == 0 {
            HISTORY_CAPACITY - 1
        } else {
            self.write_idx - 1
        };
        self.entries.get(idx)
    }
}

impl Default for HotswapHistoryRing {
    fn default() -> Self {
        Self::new()
    }
}

/// Target for an `InstantRollback` dashboard action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RollbackTarget {
    Server(String),
    Kernel,
}

/// User or automated action dispatched to the Live Zero-Reboot Hotswap Dashboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DashboardAction {
    /// Graft a new server generation via zero-reboot `hotswap`.
    TriggerServerHotswap {
        service_name: String,
        quiesce_us: u64,
        canary_ok: bool,
    },
    /// Graft a new kernel `SXKC` epoch via zero-reboot `hotswap`.
    TriggerKernelHotswap {
        quiesce_us: u64,
        sxkc_verified: bool,
    },
    /// Immediately roll back a server or the kernel to its previous generation/epoch.
    InstantRollback {
        target: RollbackTarget,
    },
    /// Run a shadow canary health check on a soaking or active server.
    RunCanaryCheck {
        service_name: String,
        healthy: bool,
        latency_us: u64,
    },
    /// Stage an A/B boot slot for a scheduled `Reboot`.
    StageRebootSlot {
        slot: BootSlot,
    },
}

/// Result of applying a `DashboardAction`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionOutcome {
    ServerHotswapped {
        service_name: String,
        new_generation: u64,
        quiesce_us: u64,
        badge: QuiesceBadge,
    },
    ServerAutoRolledBack {
        service_name: String,
        restored_generation: u64,
        quiesce_us: u64,
        badge: QuiesceBadge,
    },
    KernelHotswapped {
        new_epoch: u64,
        quiesce_us: u64,
        badge: QuiesceBadge,
    },
    KernelAutoRolledBack {
        restored_epoch: u64,
        quiesce_us: u64,
        badge: QuiesceBadge,
    },
    CanaryPassed {
        service_name: String,
        generation: u64,
        latency_us: u64,
    },
    CanaryFailedRolledBack {
        service_name: String,
        restored_generation: u64,
        latency_us: u64,
    },
    RolledBack {
        target: RollbackTarget,
        restored_generation_or_epoch: u64,
    },
    RebootSlotStaged {
        staged_slot: BootSlot,
        active_slot: BootSlot,
    },
}

/// Errors returned when an action cannot be executed against the current dashboard state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DashboardError {
    UnknownService(String),
    SxkcNotReady,
    RollbackUnavailable(String),
}

/// Complete state model for the SexOS Settings Live Zero-Reboot Hotswap Dashboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotswapDashboardState {
    pub uptime_secs_without_reboot: u64,
    pub reboots_avoided: u64,
    pub kernel_epoch: u64,
    pub sxkc_ready: bool,
    pub active_slot: BootSlot,
    pub staged_slot: Option<BootSlot>,
    pub last_kernel_quiesce_us: u64,
    pub kernel_rollback_available: bool,
    previous_kernel_epoch: Option<u64>,
    pub servers: Vec<ServerHotswapRow>,
    pub history: HotswapHistoryRing,
}

impl HotswapDashboardState {
    /// Creates an initialized dashboard populated with the 7 core SexOS `boot_dag` servers.
    pub fn new(initial_uptime_secs: u64, active_slot: BootSlot, sxkc_ready: bool) -> Self {
        let mut servers = Vec::with_capacity(CORE_SERVER_NAMES.len());
        for name in CORE_SERVER_NAMES {
            servers.push(ServerHotswapRow::new(name));
        }
        Self {
            uptime_secs_without_reboot: initial_uptime_secs,
            reboots_avoided: 0,
            kernel_epoch: 1,
            sxkc_ready,
            active_slot,
            staged_slot: None,
            last_kernel_quiesce_us: 0,
            kernel_rollback_available: false,
            previous_kernel_epoch: None,
            servers,
            history: HotswapHistoryRing::new(),
        }
    }

    /// Creates a dashboard with custom server rows.
    pub fn with_servers(
        initial_uptime_secs: u64,
        active_slot: BootSlot,
        sxkc_ready: bool,
        server_names: &[&str],
    ) -> Self {
        let mut servers = Vec::with_capacity(server_names.len());
        for name in server_names {
            servers.push(ServerHotswapRow::new(name));
        }
        Self {
            uptime_secs_without_reboot: initial_uptime_secs,
            reboots_avoided: 0,
            kernel_epoch: 1,
            sxkc_ready,
            active_slot,
            staged_slot: None,
            last_kernel_quiesce_us: 0,
            kernel_rollback_available: false,
            previous_kernel_epoch: None,
            servers,
            history: HotswapHistoryRing::new(),
        }
    }

    /// Looks up a server row by service name.
    pub fn server(&self, service_name: &str) -> Option<&ServerHotswapRow> {
        self.servers
            .iter()
            .find(|row| row.service_name == service_name)
    }

    /// Returns the `< 50_000 us` kernel `SXKC` quiesce SLA badge.
    pub fn kernel_sxkc_badge(&self) -> QuiesceBadge {
        QuiesceBadge::for_kernel(self.last_kernel_quiesce_us, self.kernel_epoch)
    }

    /// Applies a dashboard action at timestamp `now_secs`, enforcing SLA badges,
    /// automatic rollback transitions, `reboots_avoided` accounting, and history logging.
    pub fn apply_action(
        &mut self,
        action: DashboardAction,
        now_secs: u64,
    ) -> Result<ActionOutcome, DashboardError> {
        if now_secs > self.uptime_secs_without_reboot {
            self.uptime_secs_without_reboot = now_secs;
        }

        match action {
            DashboardAction::TriggerServerHotswap {
                service_name,
                quiesce_us,
                canary_ok,
            } => self.handle_server_hotswap(&service_name, quiesce_us, canary_ok, now_secs),

            DashboardAction::TriggerKernelHotswap {
                quiesce_us,
                sxkc_verified,
            } => self.handle_kernel_hotswap(quiesce_us, sxkc_verified, now_secs),

            DashboardAction::InstantRollback { target } => {
                self.handle_instant_rollback(target, now_secs)
            }

            DashboardAction::RunCanaryCheck {
                service_name,
                healthy,
                latency_us,
            } => self.handle_canary_check(&service_name, healthy, latency_us, now_secs),

            DashboardAction::StageRebootSlot { slot } => {
                self.handle_stage_reboot_slot(slot, now_secs)
            }
        }
    }

    fn handle_server_hotswap(
        &mut self,
        service_name: &str,
        quiesce_us: u64,
        canary_ok: bool,
        now_secs: u64,
    ) -> Result<ActionOutcome, DashboardError> {
        let idx = self
            .servers
            .iter()
            .position(|row| row.service_name == service_name)
            .ok_or_else(|| DashboardError::UnknownService(service_name.to_string()))?;

        // Transition into quiesce phase before evaluating SLA and canary status.
        self.servers[idx].status = ServerHotswapStatus::Quiescing;
        self.servers[idx].last_quiesce_us = quiesce_us;

        let within_sla = quiesce_us < SERVER_QUIESCE_BUDGET_US;
        let badge = if within_sla {
            QuiesceBadge::WithinBudget
        } else {
            QuiesceBadge::OverBudget
        };

        if !within_sla || !canary_ok {
            let restored_gen = self.servers[idx].generation;
            self.servers[idx].status = ServerHotswapStatus::RolledBack;
            let reason = if !within_sla {
                format!(
                    "quiesce {} exceeded < {} us budget; auto-rollback pruned candidate",
                    format_us(quiesce_us),
                    SERVER_QUIESCE_BUDGET_US
                )
            } else {
                String::from("canary probe failed; auto-rollback pruned candidate")
            };
            self.history.push(HotswapHistoryEntry {
                sequence: 0,
                timestamp_secs: now_secs,
                kind: HistoryEventKind::AutoRollback,
                target: service_name.to_string(),
                generation_or_epoch: restored_gen,
                quiesce_us,
                badge,
                note: reason,
            });
            return Ok(ActionOutcome::ServerAutoRolledBack {
                service_name: service_name.to_string(),
                restored_generation: restored_gen,
                quiesce_us,
                badge,
            });
        }

        let prev_gen = self.servers[idx].generation;
        let new_gen = prev_gen.saturating_add(1);
        self.servers[idx].previous_generation = Some(prev_gen);
        self.servers[idx].generation = new_gen;
        self.servers[idx].total_hotswaps = self.servers[idx].total_hotswaps.saturating_add(1);
        self.servers[idx].rollback_available = true;
        self.servers[idx].status = ServerHotswapStatus::CanarySoaking;

        self.reboots_avoided = self.reboots_avoided.saturating_add(1);

        self.history.push(HotswapHistoryEntry {
            sequence: 0,
            timestamp_secs: now_secs,
            kind: HistoryEventKind::ServerHotswap,
            target: service_name.to_string(),
            generation_or_epoch: new_gen,
            quiesce_us,
            badge,
            note: format!(
                "graft gen {} via live hotswap (quiesce {})",
                new_gen,
                format_us(quiesce_us)
            ),
        });

        Ok(ActionOutcome::ServerHotswapped {
            service_name: service_name.to_string(),
            new_generation: new_gen,
            quiesce_us,
            badge,
        })
    }

    fn handle_kernel_hotswap(
        &mut self,
        quiesce_us: u64,
        sxkc_verified: bool,
        now_secs: u64,
    ) -> Result<ActionOutcome, DashboardError> {
        if !self.sxkc_ready {
            return Err(DashboardError::SxkcNotReady);
        }

        self.last_kernel_quiesce_us = quiesce_us;
        let within_sla = quiesce_us < KERNEL_SXKC_BUDGET_US;
        let badge = if within_sla {
            QuiesceBadge::WithinBudget
        } else {
            QuiesceBadge::OverBudget
        };

        if !within_sla || !sxkc_verified {
            let restored_epoch = self.kernel_epoch;
            let reason = if !within_sla {
                format!(
                    "SXKC quiesce {} exceeded < {} us budget; auto-rollback pruned candidate",
                    format_us(quiesce_us),
                    KERNEL_SXKC_BUDGET_US
                )
            } else {
                String::from("SXKC capsule verification failed; auto-rollback pruned candidate")
            };
            self.history.push(HotswapHistoryEntry {
                sequence: 0,
                timestamp_secs: now_secs,
                kind: HistoryEventKind::AutoRollback,
                target: String::from("kernel/SXKC"),
                generation_or_epoch: restored_epoch,
                quiesce_us,
                badge,
                note: reason,
            });
            return Ok(ActionOutcome::KernelAutoRolledBack {
                restored_epoch,
                quiesce_us,
                badge,
            });
        }

        let prev_epoch = self.kernel_epoch;
        let new_epoch = prev_epoch.saturating_add(1);
        self.previous_kernel_epoch = Some(prev_epoch);
        self.kernel_epoch = new_epoch;
        self.kernel_rollback_available = true;
        self.reboots_avoided = self.reboots_avoided.saturating_add(1);

        self.history.push(HotswapHistoryEntry {
            sequence: 0,
            timestamp_secs: now_secs,
            kind: HistoryEventKind::KernelSxkcHotswap,
            target: String::from("kernel/SXKC"),
            generation_or_epoch: new_epoch,
            quiesce_us,
            badge,
            note: format!(
                "graft SXKC epoch {} via live hotswap (quiesce {})",
                new_epoch,
                format_us(quiesce_us)
            ),
        });

        Ok(ActionOutcome::KernelHotswapped {
            new_epoch,
            quiesce_us,
            badge,
        })
    }

    fn handle_instant_rollback(
        &mut self,
        target: RollbackTarget,
        now_secs: u64,
    ) -> Result<ActionOutcome, DashboardError> {
        match &target {
            RollbackTarget::Server(service_name) => {
                let idx = self
                    .servers
                    .iter()
                    .position(|row| row.service_name == *service_name)
                    .ok_or_else(|| DashboardError::UnknownService(service_name.clone()))?;

                if !self.servers[idx].rollback_available {
                    return Err(DashboardError::RollbackUnavailable(service_name.clone()));
                }

                let restored = self.servers[idx]
                    .previous_generation
                    .unwrap_or_else(|| self.servers[idx].generation.saturating_sub(1).max(1));
                self.servers[idx].generation = restored;
                self.servers[idx].previous_generation = None;
                self.servers[idx].rollback_available = false;
                self.servers[idx].status = ServerHotswapStatus::RolledBack;

                self.history.push(HotswapHistoryEntry {
                    sequence: 0,
                    timestamp_secs: now_secs,
                    kind: HistoryEventKind::InstantRollback,
                    target: service_name.clone(),
                    generation_or_epoch: restored,
                    quiesce_us: self.servers[idx].last_quiesce_us,
                    badge: self.servers[idx].quiesce_badge(),
                    note: format!("prune active generation; restored gen {}", restored),
                });

                Ok(ActionOutcome::RolledBack {
                    target,
                    restored_generation_or_epoch: restored,
                })
            }
            RollbackTarget::Kernel => {
                if !self.kernel_rollback_available {
                    return Err(DashboardError::RollbackUnavailable(String::from(
                        "kernel/SXKC",
                    )));
                }

                let restored = self
                    .previous_kernel_epoch
                    .unwrap_or_else(|| self.kernel_epoch.saturating_sub(1).max(1));
                self.kernel_epoch = restored;
                self.previous_kernel_epoch = None;
                self.kernel_rollback_available = false;

                self.history.push(HotswapHistoryEntry {
                    sequence: 0,
                    timestamp_secs: now_secs,
                    kind: HistoryEventKind::InstantRollback,
                    target: String::from("kernel/SXKC"),
                    generation_or_epoch: restored,
                    quiesce_us: self.last_kernel_quiesce_us,
                    badge: self.kernel_sxkc_badge(),
                    note: format!("prune active SXKC epoch; restored epoch {}", restored),
                });

                Ok(ActionOutcome::RolledBack {
                    target,
                    restored_generation_or_epoch: restored,
                })
            }
        }
    }

    fn handle_canary_check(
        &mut self,
        service_name: &str,
        healthy: bool,
        latency_us: u64,
        now_secs: u64,
    ) -> Result<ActionOutcome, DashboardError> {
        let idx = self
            .servers
            .iter()
            .position(|row| row.service_name == service_name)
            .ok_or_else(|| DashboardError::UnknownService(service_name.to_string()))?;

        let within_sla = latency_us < SERVER_QUIESCE_BUDGET_US;
        let badge = if within_sla {
            QuiesceBadge::WithinBudget
        } else {
            QuiesceBadge::OverBudget
        };

        if healthy && within_sla {
            self.servers[idx].status = ServerHotswapStatus::Healthy;
            self.servers[idx].last_quiesce_us = latency_us;
            let gen = self.servers[idx].generation;
            self.history.push(HotswapHistoryEntry {
                sequence: 0,
                timestamp_secs: now_secs,
                kind: HistoryEventKind::CanaryCheck,
                target: service_name.to_string(),
                generation_or_epoch: gen,
                quiesce_us: latency_us,
                badge,
                note: format!(
                    "canary verified for gen {} ({})",
                    gen,
                    format_us(latency_us)
                ),
            });
            Ok(ActionOutcome::CanaryPassed {
                service_name: service_name.to_string(),
                generation: gen,
                latency_us,
            })
        } else {
            let restored = if self.servers[idx].rollback_available {
                let prev = self.servers[idx]
                    .previous_generation
                    .unwrap_or_else(|| self.servers[idx].generation.saturating_sub(1).max(1));
                self.servers[idx].generation = prev;
                self.servers[idx].previous_generation = None;
                self.servers[idx].rollback_available = false;
                prev
            } else {
                self.servers[idx].generation
            };
            self.servers[idx].last_quiesce_us = latency_us;
            self.servers[idx].status = ServerHotswapStatus::RolledBack;

            self.history.push(HotswapHistoryEntry {
                sequence: 0,
                timestamp_secs: now_secs,
                kind: HistoryEventKind::AutoRollback,
                target: service_name.to_string(),
                generation_or_epoch: restored,
                quiesce_us: latency_us,
                badge,
                note: format!(
                    "canary failed ({}); auto-rollback restored gen {}",
                    format_us(latency_us),
                    restored
                ),
            });

            Ok(ActionOutcome::CanaryFailedRolledBack {
                service_name: service_name.to_string(),
                restored_generation: restored,
                latency_us,
            })
        }
    }

    fn handle_stage_reboot_slot(
        &mut self,
        slot: BootSlot,
        now_secs: u64,
    ) -> Result<ActionOutcome, DashboardError> {
        self.staged_slot = Some(slot);
        self.history.push(HotswapHistoryEntry {
            sequence: 0,
            timestamp_secs: now_secs,
            kind: HistoryEventKind::StageRebootSlot,
            target: slot.label().to_string(),
            generation_or_epoch: self.kernel_epoch,
            quiesce_us: 0,
            badge: QuiesceBadge::Idle,
            note: format!("staged {} for next Reboot", slot.label()),
        });
        Ok(ActionOutcome::RebootSlotStaged {
            staged_slot: slot,
            active_slot: self.active_slot,
        })
    }

    /// Renders canonical SexOS Settings UI summary lines for the Live Zero-Reboot
    /// Hotswap Dashboard.
    ///
    /// Uses exclusively canonical SexOS UI terminology (`graft`, `prune`, `hotswap`,
    /// `Reboot`) and pure integer formatting.
    pub fn render_summary_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        lines.push(String::from("Live Zero-Reboot Hotswap Dashboard"));
        lines.push(format!(
            "Uptime without Reboot: {} | Reboots avoided: {}",
            format_uptime_secs(self.uptime_secs_without_reboot),
            self.reboots_avoided
        ));

        let sxkc_state = if self.sxkc_ready { "READY" } else { "NOT_READY" };
        let kernel_badge = self.kernel_sxkc_badge();
        lines.push(format!(
            "Kernel SXKC: epoch {} | state {} | quiesce {} | badge {} (< {} us) | rollback {}",
            self.kernel_epoch,
            sxkc_state,
            format_us(self.last_kernel_quiesce_us),
            kernel_badge.label(),
            KERNEL_SXKC_BUDGET_US,
            if self.kernel_rollback_available {
                "ready"
            } else {
                "none"
            }
        ));

        let staged_label = match self.staged_slot {
            Some(slot) => slot.label(),
            None => "none",
        };
        lines.push(format!(
            "Boot slots: active {} | staged Reboot slot {}",
            self.active_slot.label(),
            staged_label
        ));

        lines.push(format!(
            "Actions: graft live hotswap | prune via instant rollback | stage Reboot slot (budget < {} us)",
            SERVER_QUIESCE_BUDGET_US
        ));

        for row in &self.servers {
            lines.push(format!(
                "Server {:<11} | gen {:>3} | hotswaps {:>3} | quiesce {:>18} | badge {:<11} | status {:<14} | rollback {}",
                row.service_name,
                row.generation,
                row.total_hotswaps,
                format_us(row.last_quiesce_us),
                row.quiesce_badge().label(),
                row.status.label(),
                if row.rollback_available { "ready" } else { "none" }
            ));
        }

        lines.push(format!(
            "History: {}/{} retained ({} total events)",
            self.history.len(),
            HISTORY_CAPACITY,
            self.history.total_recorded()
        ));

        if let Some(latest) = self.history.latest() {
            lines.push(format!(
                "Latest event #{}: [{}] {} @ {} -> {}",
                latest.sequence,
                latest.kind.label(),
                latest.target,
                format_uptime_secs(latest.timestamp_secs),
                latest.note
            ));
        }

        lines
    }
}

/// Pure integer microsecond formatter (`"1250 us (1.25 ms)"`).
pub fn format_us(us: u64) -> String {
    let whole_ms = us / 1_000;
    let hundredths_ms = (us % 1_000) / 10;
    format!("{} us ({}.{:02} ms)", us, whole_ms, hundredths_ms)
}

/// Pure integer uptime formatter (`"2d 03h 04m 05s"` or `"03h 04m 05s"`).
pub fn format_uptime_secs(total_secs: u64) -> String {
    let days = total_secs / 86_400;
    let hours = (total_secs % 86_400) / 3_600;
    let mins = (total_secs % 3_600) / 60;
    let secs = total_secs % 60;
    if days > 0 {
        format!("{}d {:02}h {:02}m {:02}s", days, hours, mins, secs)
    } else {
        format!("{:02}h {:02}m {:02}s", hours, mins, secs)
    }
}

/// Audits rendered UI lines to guarantee zero non-canonical terms appear.
pub fn audit_canonical_terminology(lines: &[String]) -> Result<(), &'static str> {
    const FORBIDDEN: [&str; 4] = ["sudo", "uid 0", "hotwire", "inject"];
    for line in lines {
        let lower = line.to_ascii_lowercase();
        for term in FORBIDDEN {
            if lower.contains(term) {
                return Err(term);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dashboard_initialization_defaults() {
        let state = HotswapDashboardState::new(3_665, BootSlot::SlotA, true);
        assert_eq!(state.uptime_secs_without_reboot, 3_665);
        assert_eq!(state.reboots_avoided, 0);
        assert_eq!(state.kernel_epoch, 1);
        assert!(state.sxkc_ready);
        assert_eq!(state.active_slot, BootSlot::SlotA);
        assert_eq!(state.staged_slot, None);
        assert!(!state.kernel_rollback_available);
        assert_eq!(state.kernel_sxkc_badge(), QuiesceBadge::Idle);
        assert_eq!(state.servers.len(), CORE_SERVER_NAMES.len());
        assert!(state.history.is_empty());

        for name in CORE_SERVER_NAMES {
            let row = state.server(name).expect("core server must exist");
            assert_eq!(row.generation, 1);
            assert_eq!(row.last_quiesce_us, 0);
            assert_eq!(row.total_hotswaps, 0);
            assert_eq!(row.status, ServerHotswapStatus::Healthy);
            assert!(!row.rollback_available);
            assert_eq!(row.quiesce_badge(), QuiesceBadge::Idle);
        }
    }

    #[test]
    fn test_server_live_hotswap_within_budget() {
        let mut state = HotswapDashboardState::new(100, BootSlot::SlotA, true);
        let outcome = state
            .apply_action(
                DashboardAction::TriggerServerHotswap {
                    service_name: String::from("sexdisplay"),
                    quiesce_us: 1_850,
                    canary_ok: true,
                },
                120,
            )
            .expect("server hotswap should succeed");

        assert_eq!(
            outcome,
            ActionOutcome::ServerHotswapped {
                service_name: String::from("sexdisplay"),
                new_generation: 2,
                quiesce_us: 1_850,
                badge: QuiesceBadge::WithinBudget,
            }
        );
        assert_eq!(state.uptime_secs_without_reboot, 120);
        assert_eq!(state.reboots_avoided, 1);

        let row = state.server("sexdisplay").unwrap();
        assert_eq!(row.generation, 2);
        assert_eq!(row.total_hotswaps, 1);
        assert_eq!(row.last_quiesce_us, 1_850);
        assert_eq!(row.status, ServerHotswapStatus::CanarySoaking);
        assert!(row.rollback_available);
        assert_eq!(row.quiesce_badge(), QuiesceBadge::WithinBudget);
        assert_eq!(state.history.len(), 1);
    }

    #[test]
    fn test_server_hotswap_quiesce_over_budget_auto_rolls_back() {
        let mut state = HotswapDashboardState::new(500, BootSlot::SlotA, true);
        let outcome = state
            .apply_action(
                DashboardAction::TriggerServerHotswap {
                    service_name: String::from("sexnet"),
                    quiesce_us: 4_000, // exact boundary >= 4_000 us breaches SLA
                    canary_ok: true,
                },
                510,
            )
            .expect("over-budget hotswap should transition cleanly to auto-rollback");

        assert_eq!(
            outcome,
            ActionOutcome::ServerAutoRolledBack {
                service_name: String::from("sexnet"),
                restored_generation: 1,
                quiesce_us: 4_000,
                badge: QuiesceBadge::OverBudget,
            }
        );
        assert_eq!(state.reboots_avoided, 0);

        let row = state.server("sexnet").unwrap();
        assert_eq!(row.generation, 1);
        assert_eq!(row.total_hotswaps, 0);
        assert_eq!(row.status, ServerHotswapStatus::RolledBack);
        assert_eq!(row.quiesce_badge(), QuiesceBadge::OverBudget);
        assert_eq!(
            state.history.latest().unwrap().kind,
            HistoryEventKind::AutoRollback
        );
    }

    #[test]
    fn test_server_hotswap_canary_failure_auto_rolls_back() {
        let mut state = HotswapDashboardState::new(200, BootSlot::SlotA, true);
        let outcome = state
            .apply_action(
                DashboardAction::TriggerServerHotswap {
                    service_name: String::from("sexfiles"),
                    quiesce_us: 950,
                    canary_ok: false,
                },
                205,
            )
            .expect("canary failure should auto-rollback");

        assert_eq!(
            outcome,
            ActionOutcome::ServerAutoRolledBack {
                service_name: String::from("sexfiles"),
                restored_generation: 1,
                quiesce_us: 950,
                badge: QuiesceBadge::WithinBudget,
            }
        );
        assert_eq!(state.reboots_avoided, 0);
        let row = state.server("sexfiles").unwrap();
        assert_eq!(row.generation, 1);
        assert_eq!(row.status, ServerHotswapStatus::RolledBack);
    }

    #[test]
    fn test_canary_check_promotes_and_auto_rolls_back() {
        let mut state = HotswapDashboardState::new(1_000, BootSlot::SlotA, true);

        // First hotswap enters CanarySoaking.
        state
            .apply_action(
                DashboardAction::TriggerServerHotswap {
                    service_name: String::from("collar"),
                    quiesce_us: 1_200,
                    canary_ok: true,
                },
                1_010,
            )
            .unwrap();
        assert_eq!(
            state.server("collar").unwrap().status,
            ServerHotswapStatus::CanarySoaking
        );

        // Passing canary check promotes to Healthy.
        let pass = state
            .apply_action(
                DashboardAction::RunCanaryCheck {
                    service_name: String::from("collar"),
                    healthy: true,
                    latency_us: 800,
                },
                1_020,
            )
            .unwrap();
        assert_eq!(
            pass,
            ActionOutcome::CanaryPassed {
                service_name: String::from("collar"),
                generation: 2,
                latency_us: 800,
            }
        );
        assert_eq!(
            state.server("collar").unwrap().status,
            ServerHotswapStatus::Healthy
        );

        // Second hotswap followed by failing canary check rolls back to gen 2.
        state
            .apply_action(
                DashboardAction::TriggerServerHotswap {
                    service_name: String::from("collar"),
                    quiesce_us: 1_100,
                    canary_ok: true,
                },
                1_030,
            )
            .unwrap();
        assert_eq!(state.server("collar").unwrap().generation, 3);

        let fail = state
            .apply_action(
                DashboardAction::RunCanaryCheck {
                    service_name: String::from("collar"),
                    healthy: false,
                    latency_us: 1_500,
                },
                1_040,
            )
            .unwrap();
        assert_eq!(
            fail,
            ActionOutcome::CanaryFailedRolledBack {
                service_name: String::from("collar"),
                restored_generation: 2,
                latency_us: 1_500,
            }
        );
        let row = state.server("collar").unwrap();
        assert_eq!(row.generation, 2);
        assert_eq!(row.status, ServerHotswapStatus::RolledBack);
        assert!(!row.rollback_available);
    }

    #[test]
    fn test_kernel_sxkc_hotswap_within_budget() {
        let mut state = HotswapDashboardState::new(10_000, BootSlot::SlotA, true);
        let outcome = state
            .apply_action(
                DashboardAction::TriggerKernelHotswap {
                    quiesce_us: 24_750,
                    sxkc_verified: true,
                },
                10_050,
            )
            .expect("kernel SXKC hotswap should succeed");

        assert_eq!(
            outcome,
            ActionOutcome::KernelHotswapped {
                new_epoch: 2,
                quiesce_us: 24_750,
                badge: QuiesceBadge::WithinBudget,
            }
        );
        assert_eq!(state.kernel_epoch, 2);
        assert_eq!(state.last_kernel_quiesce_us, 24_750);
        assert_eq!(state.reboots_avoided, 1);
        assert!(state.kernel_rollback_available);
        assert_eq!(state.kernel_sxkc_badge(), QuiesceBadge::WithinBudget);
    }

    #[test]
    fn test_kernel_sxkc_over_budget_and_not_ready() {
        let mut not_ready = HotswapDashboardState::new(100, BootSlot::SlotA, false);
        let err = not_ready
            .apply_action(
                DashboardAction::TriggerKernelHotswap {
                    quiesce_us: 12_000,
                    sxkc_verified: true,
                },
                105,
            )
            .unwrap_err();
        assert_eq!(err, DashboardError::SxkcNotReady);

        let mut ready = HotswapDashboardState::new(100, BootSlot::SlotA, true);
        let over = ready
            .apply_action(
                DashboardAction::TriggerKernelHotswap {
                    quiesce_us: 50_000, // exact boundary >= 50_000 us breaches SLA
                    sxkc_verified: true,
                },
                110,
            )
            .unwrap();
        assert_eq!(
            over,
            ActionOutcome::KernelAutoRolledBack {
                restored_epoch: 1,
                quiesce_us: 50_000,
                badge: QuiesceBadge::OverBudget,
            }
        );
        assert_eq!(ready.kernel_epoch, 1);
        assert_eq!(ready.reboots_avoided, 0);
        assert_eq!(ready.kernel_sxkc_badge(), QuiesceBadge::OverBudget);
    }

    #[test]
    fn test_instant_rollback_server_and_kernel() {
        let mut state = HotswapDashboardState::new(50, BootSlot::SlotA, true);

        // Rollback before any hotswap fails cleanly.
        assert_eq!(
            state.apply_action(
                DashboardAction::InstantRollback {
                    target: RollbackTarget::Server(String::from("sexbell")),
                },
                55
            ),
            Err(DashboardError::RollbackUnavailable(String::from("sexbell")))
        );

        // Hotswap sexbell and kernel, then instant-rollback both.
        state
            .apply_action(
                DashboardAction::TriggerServerHotswap {
                    service_name: String::from("sexbell"),
                    quiesce_us: 1_500,
                    canary_ok: true,
                },
                60,
            )
            .unwrap();
        state
            .apply_action(
                DashboardAction::TriggerKernelHotswap {
                    quiesce_us: 18_000,
                    sxkc_verified: true,
                },
                70,
            )
            .unwrap();
        assert_eq!(state.reboots_avoided, 2);

        let srv_rb = state
            .apply_action(
                DashboardAction::InstantRollback {
                    target: RollbackTarget::Server(String::from("sexbell")),
                },
                80,
            )
            .unwrap();
        assert_eq!(
            srv_rb,
            ActionOutcome::RolledBack {
                target: RollbackTarget::Server(String::from("sexbell")),
                restored_generation_or_epoch: 1,
            }
        );
        assert_eq!(state.server("sexbell").unwrap().generation, 1);
        assert_eq!(
            state.server("sexbell").unwrap().status,
            ServerHotswapStatus::RolledBack
        );
        assert!(!state.server("sexbell").unwrap().rollback_available);

        let krn_rb = state
            .apply_action(
                DashboardAction::InstantRollback {
                    target: RollbackTarget::Kernel,
                },
                90,
            )
            .unwrap();
        assert_eq!(
            krn_rb,
            ActionOutcome::RolledBack {
                target: RollbackTarget::Kernel,
                restored_generation_or_epoch: 1,
            }
        );
        assert_eq!(state.kernel_epoch, 1);
        assert!(!state.kernel_rollback_available);

        // Second kernel rollback is rejected.
        assert_eq!(
            state.apply_action(
                DashboardAction::InstantRollback {
                    target: RollbackTarget::Kernel,
                },
                95
            ),
            Err(DashboardError::RollbackUnavailable(String::from(
                "kernel/SXKC"
            )))
        );
    }

    #[test]
    fn test_stage_reboot_slot_does_not_increment_reboots_avoided() {
        let mut state = HotswapDashboardState::new(300, BootSlot::SlotA, true);
        let outcome = state
            .apply_action(
                DashboardAction::StageRebootSlot {
                    slot: BootSlot::SlotB,
                },
                310,
            )
            .unwrap();

        assert_eq!(
            outcome,
            ActionOutcome::RebootSlotStaged {
                staged_slot: BootSlot::SlotB,
                active_slot: BootSlot::SlotA,
            }
        );
        assert_eq!(state.active_slot, BootSlot::SlotA);
        assert_eq!(state.staged_slot, Some(BootSlot::SlotB));
        assert_eq!(state.reboots_avoided, 0);
        assert_eq!(BootSlot::SlotA.alternate(), BootSlot::SlotB);
        assert_eq!(BootSlot::SlotB.alternate(), BootSlot::SlotA);
    }

    #[test]
    fn test_history_ring_buffer_wrap_around() {
        let mut state = HotswapDashboardState::new(0, BootSlot::SlotA, true);
        let total_events: u64 = 45;

        for i in 1..=total_events {
            state
                .apply_action(
                    DashboardAction::TriggerServerHotswap {
                        service_name: String::from("silk-shell"),
                        quiesce_us: 1_000 + (i % 500),
                        canary_ok: true,
                    },
                    i * 10,
                )
                .unwrap();
        }

        assert_eq!(state.history.len(), HISTORY_CAPACITY);
        assert_eq!(state.history.total_recorded(), total_events);
        assert_eq!(state.reboots_avoided, total_events);

        let ordered = state.history.ordered();
        assert_eq!(ordered.len(), HISTORY_CAPACITY);
        // First retained event should be sequence 14 (45 - 32 + 1).
        assert_eq!(ordered.first().unwrap().sequence, 14);
        assert_eq!(ordered.last().unwrap().sequence, 45);
        assert_eq!(state.history.latest().unwrap().sequence, 45);

        // Verify strictly increasing sequence order across wrap-around.
        for pair in ordered.windows(2) {
            assert_eq!(pair[0].sequence + 1, pair[1].sequence);
        }
    }

    #[test]
    fn test_unknown_service_returns_error() {
        let mut state = HotswapDashboardState::new(10, BootSlot::SlotB, true);
        let err = state
            .apply_action(
                DashboardAction::TriggerServerHotswap {
                    service_name: String::from("nonexistent-srv"),
                    quiesce_us: 500,
                    canary_ok: true,
                },
                20,
            )
            .unwrap_err();
        assert_eq!(
            err,
            DashboardError::UnknownService(String::from("nonexistent-srv"))
        );
    }

    #[test]
    fn test_integer_formatting_helpers() {
        assert_eq!(format_us(0), "0 us (0.00 ms)");
        assert_eq!(format_us(1_250), "1250 us (1.25 ms)");
        assert_eq!(format_us(49_999), "49999 us (49.99 ms)");
        assert_eq!(format_uptime_secs(3_665), "01h 01m 05s");
        assert_eq!(format_uptime_secs(90_061), "1d 01h 01m 01s");
    }

    #[test]
    fn test_canonical_terminology_audit_on_rendered_summary() {
        let mut state = HotswapDashboardState::new(90_061, BootSlot::SlotA, true);
        state
            .apply_action(
                DashboardAction::TriggerServerHotswap {
                    service_name: String::from("sexdrive"),
                    quiesce_us: 1_420,
                    canary_ok: true,
                },
                90_070,
            )
            .unwrap();
        state
            .apply_action(
                DashboardAction::TriggerKernelHotswap {
                    quiesce_us: 19_500,
                    sxkc_verified: true,
                },
                90_080,
            )
            .unwrap();
        state
            .apply_action(
                DashboardAction::StageRebootSlot {
                    slot: BootSlot::SlotB,
                },
                90_090,
            )
            .unwrap();

        let lines = state.render_summary_lines();
        assert!(lines.len() >= 12);
        assert_eq!(audit_canonical_terminology(&lines), Ok(()));

        let joined = lines.join("\n");
        assert!(joined.contains("hotswap"));
        assert!(joined.contains("graft"));
        assert!(joined.contains("prune"));
        assert!(joined.contains("Reboot"));
        assert!(joined.contains("SXKC"));
        assert!(joined.contains("< 4000 us"));
        assert!(joined.contains("< 50000 us"));

        // Ensure the auditor itself catches forbidden legacy terms.
        let bad = [String::from("run sudo hotwire now")];
        assert!(audit_canonical_terminology(&bad).is_err());
        let bad_uid = [String::from("escalate to UID 0")];
        assert_eq!(audit_canonical_terminology(&bad_uid), Err("uid 0"));
        let bad_inject = [String::from("Inject kernel payload")];
        assert_eq!(audit_canonical_terminology(&bad_inject), Err("inject"));
    }
}
