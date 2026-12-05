//! Read-only NVK device-info v2 facts from a single PD53 bring-up.

use core::sync::atomic::{AtomicU64, Ordering};

pub(super) const OP: u64 = 0x4e56_4402;
const VERSION: u64 = 2;
const TAG: u64 = 0xd200;
const MAX_SELECTOR: u64 = 12;
const VALUE_MASK: u64 = (1 << 48) - 1;
const WRITING: u64 = u64::MAX;
const PAGE_SIZE: u64 = 4096;

#[derive(Clone, Copy)]
pub(super) struct Epochs {
    pub service: u64,
    pub device: u64,
}

pub(super) struct Snapshot {
    epochs: Epochs,
    ids: u64,
    vram_pages: u64,
}

impl Snapshot {
    pub(super) fn from_ga104(
        epochs: Epochs,
        vendor: u16,
        product: u16,
        chipset: u16,
        boot_bytes: u64,
        rm_bytes: u64,
    ) -> Option<Self> {
        if !(1..=VALUE_MASK).contains(&epochs.service)
            || epochs.device == 0
            || vendor != 0x10de
            || !(1..u16::MAX).contains(&product)
            || chipset != 0x174
        {
            return None;
        }

        // The field is total physical VRAM, distinct from RM's usable regions.
        let vram_pages = if boot_bytes == rm_bytes
            && boot_bytes % PAGE_SIZE == 0
            && boot_bytes / PAGE_SIZE <= VALUE_MASK
        {
            boot_bytes / PAGE_SIZE
        } else {
            0
        };
        Some(Self {
            epochs,
            ids: u64::from(vendor) | (u64::from(product) << 16) | (u64::from(chipset) << 32),
            vram_pages,
        })
    }
}

pub(super) struct Store {
    service_epoch: AtomicU64,
    device_epoch: AtomicU64,
    ids: AtomicU64,
    vram_pages: AtomicU64,
}

impl Store {
    pub(super) const fn new() -> Self {
        Self {
            service_epoch: AtomicU64::new(0),
            device_epoch: AtomicU64::new(0),
            ids: AtomicU64::new(0),
            vram_pages: AtomicU64::new(0),
        }
    }

    /// Publish at most once. Readers acquire the epoch before loading facts.
    pub(super) fn publish(&self, snapshot: Snapshot) {
        if self
            .service_epoch
            .compare_exchange(0, WRITING, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        self.device_epoch
            .store(snapshot.epochs.device, Ordering::Relaxed);
        self.ids.store(snapshot.ids, Ordering::Relaxed);
        self.vram_pages
            .store(snapshot.vram_pages, Ordering::Relaxed);
        self.service_epoch
            .store(snapshot.epochs.service, Ordering::Release);
    }

    /// Zero is unavailable. The caller identity must come from the PDX envelope.
    pub(super) fn reply(
        &self,
        sender: (u32, u32),
        request: (u64, u64, u64),
        live_epochs: impl FnOnce() -> Option<Epochs>,
    ) -> u64 {
        let (version, selector, expected_epoch) = request;
        if sender.0 == 0 || sender.1 == 0 || version != VERSION || selector > MAX_SELECTOR {
            return 0;
        }

        let epoch = self.service_epoch.load(Ordering::Acquire);
        if !(1..=VALUE_MASK).contains(&epoch)
            || (expected_epoch != epoch && (selector, expected_epoch) != (0, 0))
        {
            return 0;
        }
        let Some(live) = live_epochs() else { return 0 };
        if live.service != epoch || live.device != self.device_epoch.load(Ordering::Relaxed) {
            return 0;
        }

        let value = match selector {
            0 => epoch,
            1 => self.ids.load(Ordering::Relaxed),
            7 => self.vram_pages.load(Ordering::Relaxed),
            // PCI revision, engine/classes, topology, GART, BAR aperture,
            // usable VA, bind alignment and sync support are unverified.
            _ => 0,
        };
        if value == 0 {
            0
        } else {
            ((TAG | selector) << 48) | value
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPOCHS: Epochs = Epochs {
        service: 3,
        device: 5,
    };
    const VRAM_BYTES: u64 = 8 << 30;

    fn snapshot(rm_bytes: u64) -> Snapshot {
        Snapshot::from_ga104(EPOCHS, 0x10de, 0x24dd, 0x174, VRAM_BYTES, rm_bytes).unwrap()
    }

    #[test]
    fn answers_only_complete_facts_with_exact_wire_tags() {
        assert_eq!(OP, 0x4e56_4402);
        let store = Store::new();
        store.publish(snapshot(VRAM_BYTES));
        let read =
            |selector, expected| store.reply((2, 8), (2, selector, expected), || Some(EPOCHS));
        assert_eq!(read(0, 0), 0xd200_0000_0000_0003);
        assert_eq!(read(1, 3), 0xd201_0174_24dd_10de);
        for selector in [2, 3, 4, 5, 6, 8, 9, 10, 11, 12] {
            assert_eq!(read(selector, 3), 0);
        }
        assert_eq!(read(7, 3), 0xd207_0000_0020_0000);
        assert_eq!(read(0, 3), 0xd200_0000_0000_0003);
    }

    #[test]
    fn rejects_untrusted_sender_and_malformed_or_stale_epoch_requests() {
        let store = Store::new();
        assert_eq!(store.reply((2, 8), (2, 0, 0), || unreachable!()), 0);
        store.publish(snapshot(VRAM_BYTES));
        for (sender, request) in [
            ((0, 8), (2, 0, 0)),
            ((2, 0), (2, 0, 0)),
            ((2, 8), (1, 0, 0)),
            ((2, 8), (2, 13, 3)),
            ((2, 8), (2, 1, 0)),
            ((2, 8), (2, 0, 2)),
            ((2, 8), (2, 1, (1 << 48) | 3)),
        ] {
            assert_eq!(store.reply(sender, request, || unreachable!()), 0);
        }
        for epochs in [
            None,
            Some(Epochs {
                service: 4,
                ..EPOCHS
            }),
            Some(Epochs {
                device: 6,
                ..EPOCHS
            }),
        ] {
            assert_eq!(store.reply((2, 8), (2, 0, 3), || epochs), 0);
        }
    }

    #[test]
    fn contradictory_vram_is_unavailable_and_the_snapshot_is_immutable() {
        let store = Store::new();
        store.publish(snapshot(VRAM_BYTES - PAGE_SIZE));
        store.publish(snapshot(VRAM_BYTES));
        assert_eq!(store.reply((2, 8), (2, 7, 3), || Some(EPOCHS)), 0);
        assert_eq!(
            store.reply((2, 8), (2, 1, 3), || Some(EPOCHS)),
            0xd201_0174_24dd_10de
        );
    }
}
