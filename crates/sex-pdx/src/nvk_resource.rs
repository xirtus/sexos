// SPDX-License-Identifier: MIT
//! One private VRAM or coherent system memory object in the first GPU epoch.
pub const OP: u64 = 0x4e56_5201;
pub const ALLOC: u64 = 1;
pub const FREE: u64 = 2;
pub const RESERVE: u64 = 3;
pub const MAP: u64 = 4;
pub const UNMAP: u64 = 5;
pub const RELEASE: u64 = 6;
pub const ALLOC_SYSMEM: u64 = 7;
/// (Requested page-aligned VA, allocation handle); reserves the entire object.
pub const RESERVE_AT: u64 = 8;
pub const VA: u64 = 0x0200_0000;
pub const VA_WINDOW_BYTES: u64 = 1 << 21;
/// Each attempted publication consumes a separate root and RM handle.
pub const MAP_SLOTS: usize = 2;
pub const BYTES: u64 = 32768;
pub const ALIGN: u64 = 4096;
// Epoch one, object one. The allocation is single-use in this epoch.
pub const HANDLE: u64 = (1 << 32) | 1;
pub const INVALID: u64 = u64::MAX - 1;
pub const UNAVAILABLE: u64 = u64::MAX - 2;
pub const BUSY: u64 = u64::MAX - 3;
pub const LOST: u64 = u64::MAX - 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Memory {
    Vram = 1,
    CoherentSystem = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Allocation {
    memory: Memory,
    bytes: u64,
}

impl Allocation {
    pub fn decode(op: u64, bytes: u64, align: u64) -> Result<Self, u64> {
        let memory = match op {
            ALLOC => Memory::Vram,
            ALLOC_SYSMEM => Memory::CoherentSystem,
            FREE | RESERVE | RESERVE_AT | MAP | UNMAP | RELEASE => return Err(INVALID),
            _ => return Err(UNAVAILABLE),
        };
        if align != ALIGN || !(ALIGN..=BYTES).contains(&bytes) || bytes % ALIGN != 0 {
            return Err(INVALID);
        }
        Ok(Self { memory, bytes })
    }

    pub fn memory(self) -> Memory {
        self.memory
    }

    pub fn bytes(self) -> u64 {
        self.bytes
    }

    /// The one-shot service admits only the initial kernel GPU epoch.
    pub fn handle(self, epoch: u64) -> Result<u64, u64> {
        if epoch != 1 {
            return Err(LOST);
        }
        Ok((epoch << 32) | self.memory as u64)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    sender: (u32, u32),
    allocation: Allocation,
    handle: u64,
}

impl Owner {
    pub fn new(sender: (u32, u32), epoch: u64, op: u64, a: u64, b: u64) -> Result<Self, u64> {
        if sender.0 == 0 || sender.1 == 0 {
            return Err(INVALID);
        }
        let allocation = Allocation::decode(op, a, b)?;
        Ok(Self {
            sender,
            allocation,
            handle: allocation.handle(epoch)?,
        })
    }

    pub fn allocation(self) -> Allocation {
        self.allocation
    }

    pub fn handle(self) -> u64 {
        self.handle
    }

    pub fn pd(self) -> u32 {
        self.sender.0
    }

    fn validate(self, sender: (u32, u32), op: u64, a: u64, b: u64, va: u64) -> Result<(), u64> {
        match op {
            ALLOC | ALLOC_SYSMEM => {
                Allocation::decode(op, a, b)?;
                Err(BUSY)
            }
            FREE | RESERVE | RESERVE_AT | MAP | UNMAP | RELEASE if self.sender != sender => {
                Err(INVALID)
            }
            FREE if (a, b) == (self.handle, 0) => Ok(()),
            RESERVE if (a, b) == (self.allocation.bytes(), ALIGN) => Ok(()),
            RESERVE_AT
                if b == self.handle
                    && a % ALIGN == 0
                    && (VA..=VA + VA_WINDOW_BYTES - self.allocation.bytes()).contains(&a) =>
            {
                Ok(())
            }
            MAP if (a, b) == (va, self.handle) => Ok(()),
            UNMAP | RELEASE if (a, b) == (va, 0) => Ok(()),
            FREE | RESERVE | RESERVE_AT | MAP | UNMAP | RELEASE => Err(INVALID),
            _ => Err(UNAVAILABLE),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VaState {
    Fresh,
    Reserved,
    Mapped,
    Unmapped,
    Released,
}

impl VaState {
    fn transition(self, op: u64) -> Result<Self, u64> {
        use VaState::*;
        match (self, op) {
            (Fresh, RESERVE | RESERVE_AT) | (Released, RESERVE_AT) => Ok(Reserved),
            (Reserved, MAP) => Ok(Mapped),
            (Mapped, UNMAP) => Ok(Unmapped),
            (Reserved | Unmapped, RELEASE) => Ok(Released),
            (Fresh | Released, FREE) => Ok(self),
            (_, FREE | RESERVE | RESERVE_AT) => Err(BUSY),
            _ => Err(INVALID),
        }
    }
}

/// One reservation at a time. Slots used for published roots remain spent
/// even after UNMAP succeeds and the owner releases the reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaLease {
    state: VaState,
    va: u64,
    used: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Reserve { va: u64 },
    Map { va: u64, slot: usize },
    Unmap,
    Release,
    Free,
}

impl Default for VaLease {
    fn default() -> Self {
        Self {
            state: VaState::Fresh,
            va: VA,
            used: 0,
        }
    }
}

impl VaLease {
    /// Validate an operation against this owner's allocation and reservation.
    /// Commit the returned lease only after hardware operations succeed. If
    /// publication may have failed, the service must stop and retain backing.
    pub fn request(
        self,
        owner: Owner,
        sender: (u32, u32),
        op: u64,
        a: u64,
        b: u64,
    ) -> Result<(Self, Action), u64> {
        owner.validate(sender, op, a, b, self.va)?;
        let mut next = Self {
            state: self.state.transition(op)?,
            ..self
        };
        let action = match op {
            RESERVE | RESERVE_AT => {
                if self.used == MAP_SLOTS {
                    return Err(BUSY);
                }
                next.va = if op == RESERVE_AT { a } else { VA };
                Action::Reserve { va: next.va }
            }
            MAP => {
                next.used += 1;
                Action::Map {
                    va: self.va,
                    slot: self.used,
                }
            }
            UNMAP => Action::Unmap,
            RELEASE => Action::Release,
            FREE => Action::Free,
            _ => return Err(UNAVAILABLE),
        };
        Ok((next, action))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocation_bounds_and_epoch() {
        for op in [ALLOC, ALLOC_SYSMEM] {
            for bytes in [0, ALIGN - 1, ALIGN + 1, BYTES + ALIGN, u64::MAX] {
                assert_eq!(Allocation::decode(op, bytes, ALIGN), Err(INVALID));
            }
            assert_eq!(Allocation::decode(op, ALIGN, 2 * ALIGN), Err(INVALID));
            for count in 1..=BYTES / ALIGN {
                let allocation = Allocation::decode(op, count * ALIGN, ALIGN).unwrap();
                assert_eq!(allocation.bytes(), count * ALIGN);
                for epoch in [0, 2, u64::MAX] {
                    assert_eq!(allocation.handle(epoch), Err(LOST));
                }
            }
        }
    }

    #[test]
    fn ownership_and_binding() {
        let who = (4, 5);
        let owner = Owner::new(who, 1, ALLOC, BYTES, ALIGN).unwrap();
        assert_eq!(owner.handle(), HANDLE);
        let lease = VaLease::default();
        assert_eq!(lease.request(owner, who, ALLOC, BYTES, ALIGN), Err(BUSY));
        let sysmem = Owner::new(who, 1, ALLOC_SYSMEM, ALIGN, ALIGN).unwrap();
        assert_ne!(sysmem.handle(), HANDLE);
        assert_eq!(
            lease.request(sysmem, who, RESERVE, BYTES, ALIGN),
            Err(INVALID)
        );
        let (reserved, action) = lease.request(sysmem, who, RESERVE, ALIGN, ALIGN).unwrap();
        assert_eq!(action, Action::Reserve { va: VA });
        assert_eq!(reserved.request(sysmem, who, MAP, VA, HANDLE), Err(INVALID));
        assert!(reserved
            .request(sysmem, who, MAP, VA, sysmem.handle())
            .is_ok());
        assert_eq!(
            reserved.request(sysmem, who, MAP, VA + ALIGN, sysmem.handle()),
            Err(INVALID)
        );
        for sender in [(4, 6), (3, 5), (0, 0)] {
            for (op, a, b) in [
                (FREE, HANDLE, 0),
                (RESERVE, BYTES, ALIGN),
                (RESERVE_AT, VA + ALIGN, HANDLE),
                (MAP, VA, HANDLE),
                (UNMAP, VA, 0),
                (RELEASE, VA, 0),
            ] {
                assert_eq!(lease.request(owner, sender, op, a, b), Err(INVALID));
            }
        }
        assert_eq!(
            lease.request(owner, who, FREE, HANDLE, 0),
            Ok((lease, Action::Free))
        );
        assert_eq!(lease.request(owner, who, FREE, HANDLE + 1, 0), Err(INVALID));
        assert_eq!(lease.request(owner, who, 9, 0, 0), Err(UNAVAILABLE));
    }

    #[test]
    fn selected_range_fits_entire_allocation() {
        let who = (4, 5);
        let owner = Owner::new(who, 1, ALLOC, BYTES, ALIGN).unwrap();
        let lease = VaLease::default();
        let last_start = VA + VA_WINDOW_BYTES - BYTES;
        for va in [VA - ALIGN, VA + 1, last_start + ALIGN, u64::MAX] {
            assert_eq!(
                lease.request(owner, who, RESERVE_AT, va, HANDLE),
                Err(INVALID)
            );
        }
        assert_eq!(
            lease.request(owner, who, RESERVE_AT, last_start, HANDLE + 1),
            Err(INVALID)
        );
        let (lease, action) = lease
            .request(owner, who, RESERVE_AT, last_start, HANDLE)
            .unwrap();
        assert_eq!(action, Action::Reserve { va: last_start });
        assert_eq!(lease.request(owner, who, MAP, VA, HANDLE), Err(INVALID));
        assert_eq!(lease.request(owner, who, RELEASE, VA, 0), Err(INVALID));
        assert_eq!(lease.request(owner, who, FREE, HANDLE, 0), Err(BUSY));
    }

    #[test]
    fn each_publication_uses_a_fresh_slot() {
        let who = (4, 5);
        let owner = Owner::new(who, 1, ALLOC, BYTES, ALIGN).unwrap();
        let mut lease = VaLease::default();
        let va = VA + ALIGN;
        // A reservation released before MAP consumes no slot.
        (lease, _) = lease.request(owner, who, RESERVE_AT, va, HANDLE).unwrap();
        (lease, _) = lease.request(owner, who, RELEASE, va, 0).unwrap();
        for slot in 0..MAP_SLOTS {
            let va = va + slot as u64 * ALIGN;
            (lease, _) = lease.request(owner, who, RESERVE_AT, va, HANDLE).unwrap();
            let (mapped, action) = lease.request(owner, who, MAP, va, HANDLE).unwrap();
            assert_eq!(action, Action::Map { va, slot });
            assert_eq!(mapped.request(owner, who, MAP, va, HANDLE), Err(INVALID));
            assert_eq!(
                mapped.request(owner, who, UNMAP, va - ALIGN, 0),
                Err(INVALID)
            );
            (lease, _) = mapped.request(owner, who, UNMAP, va, 0).unwrap();
            assert_eq!(lease.request(owner, who, MAP, va, HANDLE), Err(INVALID));
            (lease, _) = lease.request(owner, who, RELEASE, va, 0).unwrap();
        }
        assert_eq!(lease.request(owner, who, RESERVE_AT, va, HANDLE), Err(BUSY));
        assert_eq!(
            lease.request(owner, who, FREE, HANDLE, 0),
            Ok((lease, Action::Free))
        );
    }

    #[test]
    fn va_lifetime() {
        use VaState::*;
        assert_eq!(Fresh.transition(MAP), Err(INVALID));
        assert_eq!(Fresh.transition(RESERVE), Ok(Reserved));
        assert_eq!(Reserved.transition(MAP), Ok(Mapped));
        assert_eq!(Mapped.transition(FREE), Err(BUSY));
        assert_eq!(Mapped.transition(RELEASE), Err(INVALID));
        assert_eq!(Mapped.transition(UNMAP), Ok(Unmapped));
        assert_eq!(Unmapped.transition(MAP), Err(INVALID));
        assert_eq!(Unmapped.transition(RELEASE), Ok(Released));
        assert_eq!(Released.transition(FREE), Ok(Released));
    }
}
