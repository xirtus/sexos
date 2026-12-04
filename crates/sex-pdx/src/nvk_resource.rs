// SPDX-License-Identifier: MIT
//! One private, never-bound 32 KiB memory-list object in the first service epoch.
pub const OP: u64 = 0x4e56_5201;
pub const ALLOC: u64 = 1;
pub const FREE: u64 = 2;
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
        FREE => Err(INVALID),
        _ => Err(UNAVAILABLE),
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
