// SPDX-License-Identifier: GPL-3.0-only
//! One CPU-only read view of the GA104 instance aperture per firmware epoch.

const PAGE: u64 = 4096;
const FRAME: u64 = 0x000f_ffff_ffff_f000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Resource {
    base: u64,
    bytes: u64,
}

impl Resource {
    fn new(base: u64, bytes: u64) -> Option<Self> {
        if base == 0
            || !bytes.is_power_of_two()
            || !(2 * PAGE..=1 << 32).contains(&bytes)
            || base % bytes != 0
            || base.checked_add(bytes - PAGE)? & !FRAME != 0
        {
            return None;
        }
        Some(Self { base, bytes })
    }

    fn page(self, offset: u64) -> Option<u64> {
        if offset % PAGE != 0 || offset.checked_add(PAGE)? > self.bytes / 2 {
            return None;
        }
        Some(self.base + offset)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lease {
    Idle { retired_epoch: u64 },
    Mapped { epoch: u64 },
    Revoking { epoch: u64 },
}

impl Lease {
    fn permits(self, epoch: u64) -> bool {
        matches!(self, Self::Idle { retired_epoch } if epoch > retired_epoch)
    }

    fn active(self) -> bool {
        !matches!(self, Self::Idle { .. })
    }

    fn revoke(&mut self, expected: Option<u64>) -> Option<u64> {
        match *self {
            Self::Mapped { epoch } if expected.is_none() || expected == Some(epoch) => {
                *self = Self::Revoking { epoch };
                Some(epoch)
            }
            _ => None,
        }
    }
}

fn leaf_value(page: u64, key: u8) -> u64 {
    const PRESENT_USER_UC: u64 = 1 | (1 << 2) | (1 << 3) | (1 << 4);
    page | PRESENT_USER_UC | (u64::from(key) << 59) | (1 << 63)
}

#[cfg(any(not(test), target_os = "none"))]
mod runtime {
    use super::*;
    use crate::capability::ProtectionDomain;
    use crate::hal::pci::PciDevice;
    use alloc::vec::Vec;
    use core::ops::Range;
    use sex_pdx::nvidia_gpu as gpu;
    use spin::Mutex;

    struct Window {
        resource: Resource,
        va: u64,
        leaf: u64,
        key: u8,
        lease: Lease,
        exclusions: Vec<Range<u64>>,
    }

    static WINDOW: Mutex<Option<Window>> = Mutex::new(None);

    pub(crate) fn is_target(bus: u8, dev: u8, func: u8, vendor: u16, device: u16) -> bool {
        (bus, dev, func, vendor, device) == (1, 0, 0, 0x10de, 0x24dd)
    }

    pub(crate) fn reserve(pd: &ProtectionDomain, slot: u64, dev: &PciDevice) {
        if pd.id != gpu::GPU_PD
            || slot != gpu::SLOT
            || !is_target(dev.bus, dev.dev, dev.func, dev.vendor_id, dev.device_id)
            || dev.read_u32(0x1c) & 7 != 4
        {
            return;
        }
        let Some(resource) = dev
            .probe_boot_bar_any(3)
            .and_then(|(base, bytes)| Resource::new(base, bytes))
        else {
            return;
        };
        let Some(exclusions) = boot_exclusions(resource) else {
            return;
        };
        let Some((va, leaf)) = crate::boot_memory::reserve_gpu_bar3_leaf() else {
            return;
        };
        assert_eq!(unsafe { core::ptr::read_volatile(leaf as *const u64) }, 0);
        let mut window = WINDOW.lock();
        assert!(window.is_none());
        *window = Some(Window {
            resource,
            va,
            leaf,
            key: pd.pku_key,
            lease: Lease::Idle { retired_epoch: 0 },
            exclusions,
        });
    }

    pub(crate) fn open_view() {
        if let Some(window) = WINDOW.lock().as_ref() {
            let _ = crate::views::open(crate::views::GPU_BAR3_VIEW, window.va);
        }
    }

    // Retain intersecting firmware ranges while the BOOT map is available.
    fn boot_exclusions(resource: Resource) -> Option<Vec<Range<u64>>> {
        let map = crate::MEMMAP_REQUEST.response()?;
        let mut exclusions = Vec::new();
        let host_end = resource.base + resource.bytes / 2;
        for range in map.entries() {
            if range.type_ == limine::memmap::MEMMAP_RESERVED {
                continue;
            }
            let start = range.base.max(resource.base);
            let end = range.base.checked_add(range.length)?.min(host_end);
            if start < end {
                exclusions.push(start..end);
            }
        }
        Some(exclusions)
    }

    pub(crate) fn resource_bytes() -> Option<u64> {
        let guard = WINDOW.lock();
        let resource = guard.as_ref()?.resource;
        (resource.base == live_bar3()?).then_some(resource.bytes)
    }

    fn live_bar3() -> Option<u64> {
        let read = |offset| unsafe { crate::hal::pci::pci_config_read(1, 0, 0, offset) };
        let guard = crate::gpu_bar0_boot_adapter::read_fn0_runtime_guard(1, 0, 0).ok()?;
        if guard.pci_id != crate::gpu_flr_policy::X17_GPU_PCI_ID
            || guard.config_command & sex_pdx::pci_command::MEMORY == 0
            || guard.pmcsr? & 3 != 0
        {
            return None;
        }
        crate::pci_flr_receipt::read_ga104_bars(guard.pci_id, read)
            .ok()
            .map(|bars| bars.bar3)
    }

    /// The caller holds the firmware epoch lock. The driver owns GPU VMA
    /// translation and must finish its invalidate before requesting this page.
    pub(crate) fn map(epoch: u64, offset: u64) -> Option<u64> {
        if !crate::smp::shootdown_covers_all() {
            return None;
        }
        let pat = unsafe {
            x86_64::registers::model_specific::Msr::new(crate::gpu_bar0_window::IA32_PAT_MSR).read()
        };
        crate::gpu_bar0_window::verify_pat_entry3_uc(pat).ok()?;
        let mut guard = WINDOW.lock();
        let window = guard.as_mut()?;
        if !window.lease.permits(epoch) {
            return None;
        }
        let page = window.resource.page(offset)?;
        if window
            .exclusions
            .iter()
            .any(|r| page < r.end && r.start < page + PAGE)
        {
            return None;
        }
        if live_bar3()? != window.resource.base {
            return None;
        }
        crate::iommu::gpu_bar3_vtd_ready()?;
        if live_bar3()? != window.resource.base {
            return None;
        }
        let leaf = window.leaf as *mut u64;
        if unsafe { core::ptr::read_volatile(leaf) } != 0 {
            return None;
        }
        unsafe {
            core::ptr::write_volatile(leaf, leaf_value(page, window.key));
        }
        window.lease = Lease::Mapped { epoch };
        x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(window.va));
        Some(window.va)
    }

    pub(crate) fn active() -> bool {
        WINDOW
            .lock()
            .as_ref()
            .is_some_and(|window| window.lease.active())
    }

    /// Revoke before teardown or replacement. Reset and command changes see
    /// Revoking until every CPU has acknowledged the cleared translation.
    pub(crate) fn release(expected: Option<u64>) -> bool {
        let (epoch, va) = {
            let mut guard = WINDOW.lock();
            let Some(window) = guard.as_mut() else {
                return expected.is_none();
            };
            if let Lease::Idle { retired_epoch } = window.lease {
                return expected.is_none() || expected == Some(retired_epoch);
            }
            if !crate::smp::shootdown_covers_all() {
                return false;
            }
            let Some(epoch) = window.lease.revoke(expected) else {
                return false;
            };
            unsafe {
                core::ptr::write_volatile(window.leaf as *mut u64, 0);
            }
            (epoch, window.va)
        };
        crate::smp::tlb::flush(va);
        WINDOW.lock().as_mut().expect("BAR3_LEAF_LOST").lease = Lease::Idle {
            retired_epoch: epoch,
        };
        true
    }
}

#[cfg(any(not(test), target_os = "none"))]
pub(crate) use runtime::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_the_page_to_the_host_half_of_a_valid_resource() {
        let resource = Resource::new(0x1_a000_0000, 32 << 20).unwrap();
        assert_eq!(resource.page(0), Some(resource.base));
        assert_eq!(
            resource.page((16 << 20) - PAGE),
            Some(resource.base + (16 << 20) - PAGE)
        );
        for offset in [1, 16 << 20, 32 << 20, u64::MAX - (PAGE - 1)] {
            assert_eq!(resource.page(offset), None);
        }
        for (base, size) in [
            (0, 2 * PAGE),
            (PAGE, 2 * PAGE),
            (1 << 52, 2 * PAGE),
            (0x10000, PAGE),
            (0x10000, 3 * PAGE),
            (1 << 34, 1 << 33),
        ] {
            assert!(Resource::new(base, size).is_none());
        }
    }

    #[test]
    fn waits_for_cpu_revocation_and_disallows_reuse_in_the_same_epoch() {
        let mut lease = Lease::Idle { retired_epoch: 0 };
        assert!(!lease.permits(0));
        assert!(lease.permits(1));
        assert!(!lease.active());
        lease = Lease::Mapped { epoch: 1 };
        assert!(!lease.permits(2));
        assert_eq!(lease.revoke(Some(2)), None);
        assert_eq!(lease.revoke(Some(1)), Some(1));
        assert!(lease.active());
        assert_eq!(lease.revoke(None), None);
        assert!(!lease.permits(2));
        lease = Lease::Idle { retired_epoch: 1 };
        assert!(!lease.permits(1));
        assert!(lease.permits(2));
    }

    #[test]
    fn leaf_is_uncached_user_nx_read_only_and_non_global() {
        let page = 0x1_a000_3000;
        let leaf = leaf_value(page, 1);
        assert_eq!(leaf & FRAME, page);
        assert_eq!(leaf & !FRAME, 0b1_1101 | (1 << 59) | (1 << 63));
    }
}
