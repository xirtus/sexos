// SPDX-License-Identifier: GPL-3.0-only
//! Generation-bound freeze of Bell's x17 GA104 HDA PCI command authority.
//! The live adapter verifies the PCI function and DMA state before creating
//! this token. A token alone does not transfer Bell's PCI capability or admit
//! a GPU FLR; the foreign-owner policy remains in force.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Freeze {
    pub owner_pd: u32,
    pub slot: u32,
    pub gpu_epoch: u64,
}

impl Freeze {
    pub(crate) fn new(owner_pd: u32, slot: u32, gpu_epoch: u64) -> Option<Self> {
        (owner_pd != 0 && slot != 0 && gpu_epoch != 0).then_some(Self { owner_pd, slot, gpu_epoch })
    }

    pub(crate) fn blocks_bus_master(self, owner_pd: u32, slot: u32) -> bool {
        self.owner_pd == owner_pd && self.slot == slot
    }

    /// A failed/incomplete reset never thaws Bell. The next admitted GPU
    /// firmware generation is the first point at which Bell may reopen.
    pub(crate) fn may_thaw(self, owner_pd: u32, slot: u32, admitted_epoch: Option<u64>) -> bool {
        self.blocks_bus_master(owner_pd, slot)
            && admitted_epoch.is_some_and(|epoch| epoch > self.gpu_epoch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freeze_stays_bound_to_bell_capability_and_new_gpu_generation() {
        let frozen = Freeze::new(10, 18, 1).unwrap();
        assert!(frozen.blocks_bus_master(10, 18));
        assert!(!frozen.blocks_bus_master(10, 16));
        assert!(!frozen.blocks_bus_master(53, 18));
        assert!(!frozen.may_thaw(10, 18, None));
        assert!(!frozen.may_thaw(10, 18, Some(1)));
        assert!(!frozen.may_thaw(53, 18, Some(2)));
        assert!(frozen.may_thaw(10, 18, Some(2)));
    }

    #[test]
    fn rejects_unbound_freeze_tokens() {
        assert_eq!(Freeze::new(0, 18, 1), None);
        assert_eq!(Freeze::new(10, 0, 1), None);
        assert_eq!(Freeze::new(10, 18, 0), None);
    }
}
