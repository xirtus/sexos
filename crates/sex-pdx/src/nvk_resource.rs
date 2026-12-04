// SPDX-License-Identifier: MIT
//! One private 32 KiB memory-list object in the first service epoch.
pub const OP: u64 = 0x4e56_5201;
pub const ALLOC: u64 = 1;
pub const FREE: u64 = 2;
pub const RESERVE: u64 = 3;
pub const MAP: u64 = 4;
pub const UNMAP: u64 = 5;
pub const RELEASE: u64 = 6;
pub const VA: u64 = 0x0200_0000;
pub const BYTES: u64 = 32768;
pub const ALIGN: u64 = 4096;
// Epoch one, object one. The allocation is single-use in this epoch.
pub const HANDLE: u64 = (1 << 32) | 1;
pub const INVALID: u64 = u64::MAX - 1;
pub const UNAVAILABLE: u64 = u64::MAX - 2;
pub const BUSY: u64 = u64::MAX - 3;
pub const LOST: u64 = u64::MAX - 4;

pub fn validate(
    owner: Option<(u32, u32)>,
    sender: (u32, u32),
    op: u64,
    a: u64,
    b: u64,
) -> Result<(), u64> {
    if sender.0 == 0 || sender.1 == 0 {
        return Err(INVALID);
    }
    match op {
        ALLOC if (a, b) != (BYTES, ALIGN) => Err(INVALID),
        ALLOC if owner.is_some() => Err(BUSY),
        ALLOC => Ok(()),
        FREE if owner == Some(sender) && (a, b) == (HANDLE, 0) => Ok(()),
        RESERVE if owner == Some(sender) && (a, b) == (BYTES, ALIGN) => Ok(()),
        MAP if owner == Some(sender) && (a, b) == (VA, HANDLE) => Ok(()),
        UNMAP | RELEASE if owner == Some(sender) && (a, b) == (VA, 0) => Ok(()),
        FREE | RESERVE | MAP | UNMAP | RELEASE => Err(INVALID),
        _ => Err(UNAVAILABLE),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaState {
    Fresh,
    Reserved,
    Mapped,
    Unmapped,
    Released,
}

impl VaState {
    pub fn transition(self, op: u64) -> Result<Self, u64> {
        use VaState::*;
        match (self, op) {
            (Fresh, RESERVE) => Ok(Reserved),
            (Reserved, MAP) => Ok(Mapped),
            (Mapped, UNMAP) => Ok(Unmapped),
            (Reserved | Unmapped, RELEASE) => Ok(Released),
            (Fresh | Released, FREE) => Ok(self),
            (_, FREE | RESERVE) => Err(BUSY),
            _ => Err(INVALID),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds_and_ownership() {
        let who = (4, 5);
        assert_eq!(validate(None, who, ALLOC, BYTES, ALIGN), Ok(()));
        assert_eq!(validate(None, who, ALLOC, 0, ALIGN), Err(INVALID));
        assert_eq!(validate(Some(who), who, ALLOC, BYTES, ALIGN), Err(BUSY));
        for sender in [(4, 6), (3, 5), (0, 0)] {
            assert_eq!(validate(Some(who), sender, FREE, HANDLE, 0), Err(INVALID));
        }
        assert_eq!(validate(Some(who), who, FREE, HANDLE, 0), Ok(()));
        assert_eq!(validate(Some(who), who, FREE, HANDLE + 1, 0), Err(INVALID));
        assert_eq!(validate(None, who, FREE, HANDLE, 0), Err(INVALID));
        assert_eq!(validate(Some(who), who, 9, 0, 0), Err(UNAVAILABLE));
    }
}

#[cfg(test)]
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
    assert_eq!(
        validate(Some((1, 2)), (1, 3), MAP, VA, HANDLE),
        Err(INVALID)
    );
    assert_eq!(
        validate(Some((1, 2)), (1, 2), MAP, VA + 4096, HANDLE),
        Err(INVALID)
    );
}
