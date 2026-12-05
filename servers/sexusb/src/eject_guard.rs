// SPDX-License-Identifier: GPL-3.0-only
//! USB safe-eject & flush-before-unmount guard (`#![no_std]`, zero-heap).
//!
//! Tracks removable mass-storage ports across their lifecycle:
//! - [`PortState::Mounted`]: attached and accepting block I/O.
//! - [`PortState::Flushing`]: eject requested while `dirty_writes > 0`; power-down and
//!   unmount are refused until a successful flush receipt (`SYNCHRONIZE CACHE`) arrives.
//! - [`PortState::ReadyToRemove`]: cache is clean (`dirty_writes == 0`) and the device
//!   may be powered down or physically unplugged safely.
//! - [`PortState::SurpriseRemoved`]: physically removed while still `Mounted` or
//!   `Flushing`, flagging an unclean-removal warning for the user.
//!
//! Pure, dependency-free `#![no_std]` logic so host tests run directly via
//! `rustc --edition=2021 --test servers/sexusb/src/eject_guard.rs`.

#![cfg_attr(not(test), allow(dead_code))]

/// Maximum number of removable mass-storage ports tracked simultaneously.
pub const MAX_STORAGE_PORTS: usize = 16;

/// Safe-eject lifecycle state for a removable mass-storage USB port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortState {
    Mounted,
    Flushing,
    ReadyToRemove,
    SurpriseRemoved,
}

/// Decision returned when software or the user requests to eject / power down a port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EjectDecision {
    /// Cache is clean (`dirty_writes == 0`); port transitioned to `ReadyToRemove`.
    ReadyToRemove,
    /// Refused: `dirty_writes > 0`. Port transitioned to `Flushing`; caller must flush
    /// and deliver a flush receipt before power-down is permitted.
    FlushRequired { dirty_writes: u32 },
    /// Refused: a flush is already in progress.
    AlreadyFlushing { dirty_writes: u32 },
    /// Port is already in `ReadyToRemove`.
    AlreadyReady,
    /// Port is not mounted (unknown or already surprise-removed).
    NotMounted,
}

/// Outcome returned when a mass-storage port physically disconnects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnplugOutcome {
    /// Device had already reached `ReadyToRemove`; clean removal, no warning needed.
    CleanRemoval,
    /// Device was physically pulled while `Mounted` or `Flushing`; user warning flagged.
    SurpriseRemoval { was_dirty: bool, lost_writes: u32 },
    /// Port was not tracked.
    UnknownPort,
}

/// Per-port mass-storage tracking entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoragePort {
    pub port_id: u32,
    pub disk_id: u8,
    pub state: PortState,
    pub dirty_writes: u32,
    pub unclean_warning: bool,
}

/// Zero-heap USB mass-storage safe-eject & flush-before-unmount guard.
pub struct SafeEjectGuard {
    ports: [Option<StoragePort>; MAX_STORAGE_PORTS],
    count: usize,
    surprise_removals: u32,
}

impl Default for SafeEjectGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl SafeEjectGuard {
    pub const fn new() -> Self {
        Self {
            ports: [None; MAX_STORAGE_PORTS],
            count: 0,
            surprise_removals: 0,
        }
    }

    pub const fn len(&self) -> usize {
        self.count
    }

    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub const fn surprise_removal_count(&self) -> u32 {
        self.surprise_removals
    }

    fn find_index(&self, port_id: u32) -> Option<usize> {
        self.ports
            .iter()
            .position(|slot| matches!(slot, Some(p) if p.port_id == port_id))
    }

    /// Look up the current entry for `port_id`.
    pub fn get(&self, port_id: u32) -> Option<&StoragePort> {
        self.find_index(port_id).and_then(|idx| self.ports[idx].as_ref())
    }

    /// Current [`PortState`] of `port_id`, if tracked.
    pub fn state(&self, port_id: u32) -> Option<PortState> {
        self.get(port_id).map(|p| p.state)
    }

    /// Current dirty write count for `port_id` (0 if unknown).
    pub fn dirty_writes(&self, port_id: u32) -> u32 {
        self.get(port_id).map_or(0, |p| p.dirty_writes)
    }

    /// Register a newly mounted removable mass-storage device on `port_id`.
    /// Replaces any stale `SurpriseRemoved` warning entry on the same port.
    pub fn mount(&mut self, port_id: u32, disk_id: u8) -> bool {
        let fresh = StoragePort {
            port_id,
            disk_id,
            state: PortState::Mounted,
            dirty_writes: 0,
            unclean_warning: false,
        };
        if let Some(idx) = self.find_index(port_id) {
            self.ports[idx] = Some(fresh);
            return true;
        }
        let Some(free) = self.ports.iter().position(|s| s.is_none()) else {
            return false;
        };
        self.ports[free] = Some(fresh);
        self.count += 1;
        true
    }

    /// Record a dirty write issued to `port_id`.
    /// Refuses writes while the port is `Flushing` or `SurpriseRemoved`.
    pub fn record_write(&mut self, port_id: u32) -> bool {
        let Some(idx) = self.find_index(port_id) else {
            return false;
        };
        let Some(entry) = self.ports[idx].as_mut() else {
            return false;
        };
        match entry.state {
            PortState::Mounted | PortState::ReadyToRemove => {
                entry.state = PortState::Mounted;
                entry.dirty_writes = entry.dirty_writes.saturating_add(1);
                true
            }
            PortState::Flushing | PortState::SurpriseRemoved => false,
        }
    }

    /// Request safe eject / unmount for `port_id`.
    ///
    /// - If `dirty_writes == 0`, transitions immediately to [`PortState::ReadyToRemove`].
    /// - If `dirty_writes > 0`, transitions to [`PortState::Flushing`] and refuses
    ///   power-down until [`Self::on_flush_receipt`] delivers a successful receipt.
    pub fn request_eject(&mut self, port_id: u32) -> EjectDecision {
        let Some(idx) = self.find_index(port_id) else {
            return EjectDecision::NotMounted;
        };
        let Some(entry) = self.ports[idx].as_mut() else {
            return EjectDecision::NotMounted;
        };
        match entry.state {
            PortState::Mounted => {
                if entry.dirty_writes == 0 {
                    entry.state = PortState::ReadyToRemove;
                    EjectDecision::ReadyToRemove
                } else {
                    entry.state = PortState::Flushing;
                    EjectDecision::FlushRequired {
                        dirty_writes: entry.dirty_writes,
                    }
                }
            }
            PortState::Flushing => EjectDecision::AlreadyFlushing {
                dirty_writes: entry.dirty_writes,
            },
            PortState::ReadyToRemove => EjectDecision::AlreadyReady,
            PortState::SurpriseRemoved => EjectDecision::NotMounted,
        }
    }

    /// True ONLY when `port_id` is in [`PortState::ReadyToRemove`] with zero dirty writes.
    /// Power-down and eject operations MUST check this guard before cutting port power.
    pub fn can_power_down(&self, port_id: u32) -> bool {
        matches!(
            self.get(port_id),
            Some(p) if p.state == PortState::ReadyToRemove && p.dirty_writes == 0
        )
    }

    /// Deliver the completion receipt of a cache flush (`SYNCHRONIZE CACHE`) for `port_id`.
    ///
    /// - On `ok == true`: clears `dirty_writes = 0`; if `Flushing`, promotes to `ReadyToRemove`.
    /// - On `ok == false`: retains `dirty_writes` and reverts `Flushing` back to `Mounted`
    ///   so power-down remains refused and the caller may retry.
    pub fn on_flush_receipt(&mut self, port_id: u32, ok: bool) -> bool {
        let Some(idx) = self.find_index(port_id) else {
            return false;
        };
        let Some(entry) = self.ports[idx].as_mut() else {
            return false;
        };
        if entry.state == PortState::SurpriseRemoved {
            return false;
        }
        if ok {
            entry.dirty_writes = 0;
            if entry.state == PortState::Flushing {
                entry.state = PortState::ReadyToRemove;
            }
            true
        } else {
            if entry.state == PortState::Flushing {
                entry.state = PortState::Mounted;
            }
            false
        }
    }

    /// Handle a physical USB disconnect on `port_id`.
    ///
    /// - If `ReadyToRemove`: clears the slot and returns [`UnplugOutcome::CleanRemoval`].
    /// - If `Mounted` or `Flushing`: transitions to [`PortState::SurpriseRemoved`],
    ///   flags `unclean_warning = true`, and returns [`UnplugOutcome::SurpriseRemoval`].
    pub fn on_physical_unplug(&mut self, port_id: u32) -> UnplugOutcome {
        let Some(idx) = self.find_index(port_id) else {
            return UnplugOutcome::UnknownPort;
        };
        let Some(entry) = self.ports[idx].as_mut() else {
            return UnplugOutcome::UnknownPort;
        };
        match entry.state {
            PortState::ReadyToRemove => {
                self.ports[idx] = None;
                self.count -= 1;
                UnplugOutcome::CleanRemoval
            }
            PortState::Mounted | PortState::Flushing => {
                let lost_writes = entry.dirty_writes;
                let was_dirty = lost_writes > 0;
                entry.state = PortState::SurpriseRemoved;
                entry.unclean_warning = true;
                self.surprise_removals = self.surprise_removals.saturating_add(1);
                UnplugOutcome::SurpriseRemoval {
                    was_dirty,
                    lost_writes,
                }
            }
            PortState::SurpriseRemoved => UnplugOutcome::UnknownPort,
        }
    }

    /// Acknowledge and clear a pending surprise-removal user warning for `port_id`.
    pub fn ack_surprise_warning(&mut self, port_id: u32) -> bool {
        let Some(idx) = self.find_index(port_id) else {
            return false;
        };
        if matches!(self.ports[idx], Some(p) if p.state == PortState::SurpriseRemoved) {
            self.ports[idx] = None;
            self.count -= 1;
            return true;
        }
        false
    }

    /// True if any port currently has an unacknowledged surprise-removal warning.
    pub fn has_unclean_warning(&self) -> bool {
        self.ports
            .iter()
            .flatten()
            .any(|p| p.unclean_warning && p.state == PortState::SurpriseRemoved)
    }

    /// Write port IDs with pending unclean-removal warnings into `out`.
    pub fn pending_warnings(&self, out: &mut [u32]) -> usize {
        let mut n = 0;
        for port in self.ports.iter().flatten() {
            if n >= out.len() {
                break;
            }
            if port.unclean_warning && port.state == PortState::SurpriseRemoved {
                out[n] = port.port_id;
                n += 1;
            }
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_mount_and_immediate_eject_when_no_dirty_writes() {
        let mut guard = SafeEjectGuard::new();
        assert!(guard.mount(3, 0));
        assert_eq!(guard.state(3), Some(PortState::Mounted));
        assert!(!guard.can_power_down(3));

        assert_eq!(guard.request_eject(3), EjectDecision::ReadyToRemove);
        assert_eq!(guard.state(3), Some(PortState::ReadyToRemove));
        assert!(guard.can_power_down(3));

        assert_eq!(guard.on_physical_unplug(3), UnplugOutcome::CleanRemoval);
        assert!(!guard.has_unclean_warning());
        assert!(guard.is_empty());
    }

    #[test]
    fn refuses_eject_while_dirty_until_flush_receipt_arrives() {
        let mut guard = SafeEjectGuard::new();
        assert!(guard.mount(5, 1));
        assert!(guard.record_write(5));
        assert!(guard.record_write(5));
        assert_eq!(guard.dirty_writes(5), 2);

        // Eject must refuse power-down and enter Flushing.
        assert_eq!(
            guard.request_eject(5),
            EjectDecision::FlushRequired { dirty_writes: 2 }
        );
        assert_eq!(guard.state(5), Some(PortState::Flushing));
        assert!(!guard.can_power_down(5));

        // New writes are blocked while flushing.
        assert!(!guard.record_write(5));
        assert_eq!(
            guard.request_eject(5),
            EjectDecision::AlreadyFlushing { dirty_writes: 2 }
        );

        // Failed flush keeps dirty writes and refuses power-down.
        assert!(!guard.on_flush_receipt(5, false));
        assert_eq!(guard.state(5), Some(PortState::Mounted));
        assert_eq!(guard.dirty_writes(5), 2);
        assert!(!guard.can_power_down(5));

        // Retry eject + successful flush receipt unlocks power-down.
        assert_eq!(
            guard.request_eject(5),
            EjectDecision::FlushRequired { dirty_writes: 2 }
        );
        assert!(guard.on_flush_receipt(5, true));
        assert_eq!(guard.state(5), Some(PortState::ReadyToRemove));
        assert_eq!(guard.dirty_writes(5), 0);
        assert!(guard.can_power_down(5));
        assert_eq!(guard.on_physical_unplug(5), UnplugOutcome::CleanRemoval);
    }

    #[test]
    fn flags_surprise_removal_when_pulled_mounted_or_flushing() {
        let mut guard = SafeEjectGuard::new();
        assert!(guard.mount(7, 2));
        assert!(guard.record_write(7));
        assert!(guard.record_write(7));
        assert!(guard.record_write(7));

        // Pulled mid-flush!
        assert_eq!(
            guard.request_eject(7),
            EjectDecision::FlushRequired { dirty_writes: 3 }
        );
        assert_eq!(
            guard.on_physical_unplug(7),
            UnplugOutcome::SurpriseRemoval {
                was_dirty: true,
                lost_writes: 3
            }
        );
        assert_eq!(guard.state(7), Some(PortState::SurpriseRemoved));
        assert!(guard.has_unclean_warning());
        assert_eq!(guard.surprise_removal_count(), 1);
        assert!(!guard.can_power_down(7));

        let mut warned = [0u32; 4];
        assert_eq!(guard.pending_warnings(&mut warned), 1);
        assert_eq!(warned[0], 7);

        // Acknowledging clears the warning slot.
        assert!(guard.ack_surprise_warning(7));
        assert!(!guard.has_unclean_warning());
        assert!(guard.is_empty());
    }

    #[test]
    fn periodic_sync_clears_dirty_writes_while_staying_mounted() {
        let mut guard = SafeEjectGuard::new();
        assert!(guard.mount(2, 0));
        assert!(guard.record_write(2));
        assert_eq!(guard.dirty_writes(2), 1);

        // Ordinary OP_SYNC while mounted clears dirty count without unmounting.
        assert!(guard.on_flush_receipt(2, true));
        assert_eq!(guard.state(2), Some(PortState::Mounted));
        assert_eq!(guard.dirty_writes(2), 0);
        assert!(!guard.can_power_down(2));

        // Subsequent eject succeeds immediately.
        assert_eq!(guard.request_eject(2), EjectDecision::ReadyToRemove);
        assert!(guard.can_power_down(2));
    }

    #[test]
    fn capacity_caps_at_16_and_remount_clears_stale_warning() {
        let mut guard = SafeEjectGuard::new();
        for p in 1..=(MAX_STORAGE_PORTS as u32) {
            assert!(guard.mount(p, (p - 1) as u8));
        }
        assert_eq!(guard.len(), MAX_STORAGE_PORTS);
        assert!(!guard.mount(99, 0));

        // Surprise-remove port 4, then re-plug on port 4 -> replaces stale warning cleanly.
        assert_eq!(
            guard.on_physical_unplug(4),
            UnplugOutcome::SurpriseRemoval {
                was_dirty: false,
                lost_writes: 0
            }
        );
        assert!(guard.has_unclean_warning());
        assert!(guard.mount(4, 3));
        assert!(!guard.has_unclean_warning());
        assert_eq!(guard.state(4), Some(PortState::Mounted));
    }
}
