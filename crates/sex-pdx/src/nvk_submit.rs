// SPDX-License-Identifier: MIT
//! First GA104 service epoch: one owner, one private compute context, one point.

pub const OP: u64 = 0x4e56_5301;
pub const CREATE: u64 = 1;
pub const DISPATCH: u64 = 2;
pub const POLL: u64 = 3;
pub const VERSION: u64 = 1;
pub const MESA_ADD_ONE: u64 = 1;
pub const POINT: u64 = 1;

pub const INVALID: u64 = u64::MAX - 1;
pub const UNAVAILABLE: u64 = u64::MAX - 2;
pub const BUSY: u64 = u64::MAX - 3;
pub const LOST: u64 = u64::MAX - 4;
const CONTEXT_TAG: u64 = 0x4e53_0000_0000_0000;
const EPOCH_MASK: u64 = 0x0000_ffff_ffff_ffff;

pub fn context_handle(epoch: u64) -> Option<u64> {
    (epoch != 0 && epoch <= EPOCH_MASK).then_some(CONTEXT_TAG | epoch)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Ready,
    Pending,
    Complete,
    Lost,
}

#[derive(Debug)]
pub struct Context {
    owner: (u32, u32),
    handle: u64,
    phase: Phase,
}

impl Context {
    pub fn create(epoch: u64, owner: (u32, u32), version: u64, flags: u64) -> Result<Self, u64> {
        if owner.0 == 0 || owner.1 == 0 || (version, flags) != (VERSION, 0) {
            return Err(INVALID);
        }
        Ok(Self {
            owner,
            handle: context_handle(epoch).ok_or(UNAVAILABLE)?,
            phase: Phase::Ready,
        })
    }

    pub fn handle(&self) -> u64 {
        self.handle
    }

    /// Consume the only submission opportunity before touching the hardware.
    pub fn begin(&mut self, owner: (u32, u32), handle: u64, command: u64) -> Result<(), u64> {
        self.check_owner(owner, handle)?;
        if command != MESA_ADD_ONE {
            return Err(INVALID);
        }
        match self.phase {
            Phase::Ready => {
                self.phase = Phase::Pending;
                Ok(())
            }
            Phase::Lost => Err(LOST),
            Phase::Pending | Phase::Complete => Err(BUSY),
        }
    }

    pub fn poll(&self, owner: (u32, u32), handle: u64, point: u64) -> Result<u64, u64> {
        self.check_owner(owner, handle)?;
        if point != POINT {
            return Err(INVALID);
        }
        match self.phase {
            Phase::Ready => Err(INVALID),
            Phase::Pending => Ok(0),
            Phase::Complete => Ok(POINT),
            Phase::Lost => Err(LOST),
        }
    }

    pub fn finish(&mut self, verified: bool) {
        if self.phase == Phase::Pending {
            self.phase = if verified {
                Phase::Complete
            } else {
                Phase::Lost
            };
        }
    }

    fn check_owner(&self, owner: (u32, u32), handle: u64) -> Result<(), u64> {
        if owner != self.owner || handle != self.handle {
            return Err(INVALID);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_owner_and_timeline() {
        let owner = (8, 9);
        assert_eq!(context_handle(0), None);
        assert_ne!(context_handle(1), context_handle(2));
        assert_eq!(context_handle(EPOCH_MASK + 1), None);
        assert!(matches!(
            Context::create(1, (8, 0), VERSION, 0),
            Err(INVALID)
        ));
        assert!(matches!(
            Context::create(1, owner, VERSION, 1),
            Err(INVALID)
        ));
        let mut context = Context::create(1, owner, VERSION, 0).unwrap();
        let handle = context.handle();
        assert_eq!(context.poll(owner, handle, POINT), Err(INVALID));
        assert_eq!(context.begin((8, 10), handle, MESA_ADD_ONE), Err(INVALID));
        assert_eq!(context.begin(owner, handle + 1, MESA_ADD_ONE), Err(INVALID));
        assert_eq!(context.begin(owner, handle, 0), Err(INVALID));
        context.finish(true);
        assert_eq!(context.begin(owner, handle, MESA_ADD_ONE), Ok(()));
        assert_eq!(context.poll(owner, handle, POINT), Ok(0));
        assert_eq!(context.poll(owner, handle, 2), Err(INVALID));
        assert_eq!(context.poll((7, 9), handle, POINT), Err(INVALID));
        assert_eq!(context.begin(owner, handle, MESA_ADD_ONE), Err(BUSY));
        context.finish(true);
        context.finish(false);
        assert_eq!(context.poll(owner, handle, POINT), Ok(POINT));
        assert_eq!(context.begin(owner, handle, MESA_ADD_ONE), Err(BUSY));
    }

    #[test]
    fn ambiguous_publication_consumes_context_without_signaling() {
        let owner = (8, 9);
        let mut context = Context::create(2, owner, VERSION, 0).unwrap();
        let handle = context.handle();
        context.begin(owner, handle, MESA_ADD_ONE).unwrap();
        context.finish(false);
        context.finish(true);
        assert_eq!(context.poll(owner, handle, POINT), Err(LOST));
        assert_eq!(context.begin(owner, handle, MESA_ADD_ONE), Err(LOST));
    }
}
