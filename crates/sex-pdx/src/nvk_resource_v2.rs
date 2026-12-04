// SPDX-License-Identifier: MIT
//! Proposed PD53 resource ABI. See ../NVK_RESOURCE_V2.md for wire and commit rules.

pub const OP: u64 = 0x4e56_5202;
pub const VERSION: u64 = 2;
pub const PAGE: u64 = 4096;
pub const SLOTS: usize = 6;
pub const MAX_OBJECT: u64 = 128 * 1024;
pub const MAX_TOTAL: u64 = 248 * 1024;
pub const STAGING_BYTES: u64 = PAGE;
pub const VA_START: u64 = 0x01e0_0000;
pub const VA_END: u64 = VA_START + 2 * 1024 * 1024;

/// Require this for each existing or proposed non-resource span in the same
/// channel VAS, including relocated commands and scratch, before publication.
pub fn clears_resource_window(start: u64, bytes: u64) -> bool {
    bytes != 0
        && start
            .checked_add(bytes)
            .is_some_and(|end| end <= VA_START || start >= VA_END)
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Method {
    Open = 1,
    AllocLocal = 2,
    AllocGart = 3,
    Free = 4,
    Bind = 5,
    Unbind = 6,
    Upload = 7,
    Download = 8,
    Close = 9,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Wire {
    pub opcode: u64,
    pub args: [u64; 3],
}

impl Wire {
    pub fn new(method: Method, target: u64, value: u64) -> Self {
        Self {
            opcode: OP,
            args: [(VERSION << 32) | method as u64, target, value],
        }
    }

    fn method(self) -> Result<Method, Error> {
        if self.opcode != OP || self.args[0] >> 32 != VERSION {
            return Err(Error::Unsupported);
        }
        match self.args[0] as u32 {
            1 => Ok(Method::Open),
            2 => Ok(Method::AllocLocal),
            3 => Ok(Method::AllocGart),
            4 => Ok(Method::Free),
            5 => Ok(Method::Bind),
            6 => Ok(Method::Unbind),
            7 => Ok(Method::Upload),
            8 => Ok(Method::Download),
            9 => Ok(Method::Close),
            _ => Err(Error::Unsupported),
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Transfer {
    pub object_offset: u32,
    pub staging_offset: u16,
    pub bytes: u16,
}

impl Transfer {
    pub fn word(self) -> u64 {
        (u64::from(self.object_offset) << 32)
            | (u64::from(self.staging_offset) << 16)
            | u64::from(self.bytes)
    }

    fn decode(word: u64, object_bytes: u64) -> Result<Self, Error> {
        let t = Self {
            object_offset: (word >> 32) as u32,
            staging_offset: (word >> 16) as u16,
            bytes: word as u16,
        };
        let n = u64::from(t.bytes);
        if n == 0
            || u64::from(t.object_offset) + n > object_bytes
            || u64::from(t.staging_offset) + n > STAGING_BYTES
        {
            return Err(Error::Invalid);
        }
        Ok(t)
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
#[repr(u64)]
pub enum Error {
    Invalid = u64::MAX - 1,
    Unsupported = u64::MAX - 2,
    Busy = u64::MAX - 3,
    Lost = u64::MAX - 4,
    Stale = u64::MAX - 5,
    Denied = u64::MAX - 6,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Placement {
    Local,
    Gart,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Action {
    Allocate {
        handle: u64,
        placement: Placement,
        bytes: u64,
    },
    Free {
        handle: u64,
    },
    Bind {
        handle: u64,
        va: u64,
        bytes: u64,
    },
    Unbind {
        handle: u64,
        va: u64,
        bytes: u64,
    },
    Upload {
        handle: u64,
        transfer: Transfer,
    },
    Download {
        handle: u64,
        transfer: Transfer,
    },
    Close,
}

#[derive(Default, Clone, Copy)]
struct Object {
    handle: u64,
    bytes: u64,
    va: u64,
    placement: Option<Placement>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BoundResource {
    pub handle: u64,
    pub bytes: u64,
    pub va: u64,
    pub placement: Placement,
}

pub struct Context {
    owner: (u32, u32),
    token: u64,
    generation: u32,
    slots: [Object; SLOTS],
    dead: bool,
}

impl Context {
    /// id must be unique for the entire server epoch, including closed contexts.
    /// Publish the returned token only after actual context creation succeeds.
    pub fn open(owner: (u32, u32), epoch: u32, id: u16, wire: Wire) -> Result<Self, Error> {
        if wire.method()? != Method::Open
            || wire.args[2] != 0
            || epoch == 0
            || epoch > 0x7fff_ffff
            || id == 0
            || id > 0xfff
        {
            return Err(Error::Invalid);
        }
        if owner.0 == 0 || owner.1 == 0 {
            return Err(Error::Denied);
        }
        if wire.args[1] != u64::from(epoch) {
            return Err(Error::Stale);
        }
        Ok(Self {
            owner,
            token: (u64::from(epoch) << 32) | (u64::from(id) << 20),
            generation: 0,
            slots: [Object::default(); SLOTS],
            dead: false,
        })
    }

    pub fn token(&self) -> u64 {
        self.token
    }

    pub fn authenticate(&self, owner: (u32, u32), epoch: u32, token: u64) -> Result<(), Error> {
        if self.owner != owner {
            return Err(Error::Denied);
        }
        if self.dead || self.token >> 32 != u64::from(epoch) {
            return Err(Error::Lost);
        }
        if self.token != token {
            return Err(Error::Stale);
        }
        Ok(())
    }

    /// Resolve exact live metadata in the activated context. The service
    /// must still pin the backing and serialize bind/free against GPU use.
    pub fn bound_resource(
        &self,
        owner: (u32, u32),
        epoch: u32,
        token: u64,
        handle: u64,
    ) -> Result<BoundResource, Error> {
        self.authenticate(owner, epoch, token)?;
        let object = self
            .slots
            .get((handle & 7) as usize)
            .filter(|object| object.handle == handle && handle != 0)
            .ok_or(Error::Stale)?;
        if object.va == 0 {
            return Err(Error::Invalid);
        }
        Ok(BoundResource {
            handle,
            bytes: object.bytes,
            va: object.va,
            placement: object.placement.ok_or(Error::Lost)?,
        })
    }

    /// Execute under exclusive context ownership. Callback errors other than
    /// Lost must guarantee no side effects. Lost poisons all further operations.
    pub fn transact(
        &mut self,
        owner: (u32, u32),
        epoch: u32,
        wire: Wire,
        execute: impl FnOnce(Action) -> Result<(), Error>,
    ) -> Result<u64, Error> {
        if self.owner != owner {
            return Err(Error::Denied);
        }
        if self.dead || self.token >> 32 != u64::from(epoch) {
            self.dead = true;
            return Err(Error::Lost);
        }
        let method = wire.method()?;
        let [_, target, value] = wire.args;
        let mut slots = self.slots;
        let mut generation = self.generation;
        let mut reply = 0;
        let action = match method {
            Method::Open => return Err(Error::Invalid),
            Method::AllocLocal | Method::AllocGart | Method::Close => {
                if target != self.token {
                    return Err(Error::Stale);
                }
                if method == Method::Close {
                    if value != 0 {
                        return Err(Error::Invalid);
                    }
                    if slots.iter().any(|s| s.handle != 0) {
                        return Err(Error::Busy);
                    }
                    Action::Close
                } else {
                    if value == 0 || value > MAX_OBJECT || value % PAGE != 0 {
                        return Err(Error::Invalid);
                    }
                    if value + slots.iter().map(|s| s.bytes).sum::<u64>() > MAX_TOTAL
                        || generation == 0x1ffff
                    {
                        return Err(Error::Busy);
                    }
                    let i = slots
                        .iter()
                        .position(|s| s.handle == 0)
                        .ok_or(Error::Busy)?;
                    generation += 1;
                    reply = self.token | (u64::from(generation) << 3) | i as u64;
                    let placement = if method == Method::AllocLocal {
                        Placement::Local
                    } else {
                        Placement::Gart
                    };
                    slots[i] = Object {
                        handle: reply,
                        bytes: value,
                        va: 0,
                        placement: Some(placement),
                    };
                    Action::Allocate {
                        handle: reply,
                        placement,
                        bytes: value,
                    }
                }
            }
            _ => {
                let i = (target & 7) as usize;
                let s = slots
                    .get(i)
                    .copied()
                    .filter(|s| s.handle != 0 && s.handle == target)
                    .ok_or(Error::Stale)?;
                match method {
                    Method::Free => {
                        if value != 0 {
                            return Err(Error::Invalid);
                        }
                        if s.va != 0 {
                            return Err(Error::Busy);
                        }
                        slots[i] = Object::default();
                        Action::Free { handle: target }
                    }
                    Method::Bind => {
                        let end = value.checked_add(s.bytes).ok_or(Error::Invalid)?;
                        if value < VA_START || end > VA_END || value % PAGE != 0 {
                            return Err(Error::Invalid);
                        }
                        if s.va != 0
                            || slots
                                .iter()
                                .any(|x| x.va != 0 && value < x.va + x.bytes && x.va < end)
                        {
                            return Err(Error::Busy);
                        }
                        slots[i].va = value;
                        Action::Bind {
                            handle: target,
                            va: value,
                            bytes: s.bytes,
                        }
                    }
                    Method::Unbind => {
                        if s.va == 0 || value != s.va {
                            return Err(Error::Invalid);
                        }
                        slots[i].va = 0;
                        Action::Unbind {
                            handle: target,
                            va: value,
                            bytes: s.bytes,
                        }
                    }
                    Method::Upload | Method::Download => {
                        let transfer = Transfer::decode(value, s.bytes)?;
                        if method == Method::Upload {
                            Action::Upload {
                                handle: target,
                                transfer,
                            }
                        } else {
                            Action::Download {
                                handle: target,
                                transfer,
                            }
                        }
                    }
                    _ => unreachable!(),
                }
            }
        };
        if let Err(e) = execute(action) {
            if e == Error::Lost {
                self.dead = true;
            }
            return Err(e);
        }
        self.generation = generation;
        self.slots = slots;
        self.dead = action == Action::Close;
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const OWNER: (u32, u32) = (12, 3);
    fn context(id: u16) -> Context {
        Context::open(OWNER, 7, id, Wire::new(Method::Open, 7, 0)).unwrap()
    }
    fn run(c: &mut Context, m: Method, target: u64, value: u64) -> Result<u64, Error> {
        c.transact(OWNER, 7, Wire::new(m, target, value), |_| Ok(()))
    }
    fn alloc(c: &mut Context, bytes: u64) -> u64 {
        let token = c.token();
        run(c, Method::AllocLocal, token, bytes).unwrap()
    }

    #[test]
    fn namespace_bounds_and_generation_exhaustion() {
        for (epoch, id) in [(0, 1), (1, 0), (1, 4096), (0x8000_0000, 1)] {
            assert_eq!(
                Context::open(OWNER, epoch, id, Wire::new(Method::Open, epoch.into(), 0)).err(),
                Some(Error::Invalid)
            );
        }
        assert_eq!(
            Context::open(OWNER, 7, 1, Wire::new(Method::Open, 6, 0)).err(),
            Some(Error::Stale)
        );
        let mut c = context(1);
        c.generation = 0x1fffe;
        let token = c.token();
        let last = alloc(&mut c, PAGE);
        run(&mut c, Method::Free, last, 0).unwrap();
        assert_eq!(
            run(&mut c, Method::AllocLocal, token, PAGE),
            Err(Error::Busy)
        );
    }

    #[test]
    fn ga104_window_clears_native_layout_and_rejects_aliases() {
        // GA104 add-one / child-VAS layout at b069280f5. Half-open intervals.
        assert_eq!((VA_START, VA_END), (0x01e0_0000, 0x0200_0000));
        assert_eq!(VA_START % (1 << 21), 0);
        for (start, bytes) in [
            (0x0060_0000, 8 * PAGE),                  // command, data, push, ring
            (0x0080_0000, 16 << 20),                  // maximum native scratch
            (0x01c0_0000, 1 << 21), // entire diagnostic slot, including absent neighbor
            (0x0200_0000, 0x1000_0000 - 0x0200_0000), // upper bound on child contexts
            (0x1_0000_0000, 1 << 29), // reserved R535 PDE
            (0x1_2060_0000, 8 * PAGE), // relocated command test
            (0x1_2080_0000, 16 << 20), // relocated scratch test
        ] {
            assert!(clears_resource_window(start, bytes));
        }
        for (start, bytes) in [
            (VA_START - PAGE, 2 * PAGE),
            (VA_START, PAGE),
            (VA_END - PAGE, PAGE * 2),
            (0, 0),
            (u64::MAX, PAGE),
        ] {
            assert!(!clears_resource_window(start, bytes));
        }
        let mut c = context(1);
        let obj = alloc(&mut c, PAGE);
        for reserved in [0x0060_0000, 0x0080_0000, 0x01c0_0000, 0x0200_0000, 1 << 32] {
            assert_eq!(
                run(&mut c, Method::Bind, obj, reserved),
                Err(Error::Invalid)
            );
        }
    }

    #[test]
    fn exact_mesa_peak_and_reuse() {
        let mut c = context(1);
        let token = c.token();
        let mut handles = [0; SLOTS];
        let mut va = VA_START;
        for (i, kib) in [4, 32, 128, 4, 64, 16].into_iter().enumerate() {
            let m = if i < 4 {
                Method::AllocLocal
            } else {
                Method::AllocGart
            };
            handles[i] = run(&mut c, m, token, kib * 1024).unwrap();
            assert_eq!(run(&mut c, Method::Bind, handles[i], va), Ok(0));
            va += kib * 1024;
        }
        assert_eq!(va - VA_START, MAX_TOTAL);
        assert_eq!(va, 0x01e3_e000);
        assert!(va <= VA_END);
        assert_eq!(
            run(&mut c, Method::AllocGart, token, PAGE),
            Err(Error::Busy)
        );
        assert_eq!(run(&mut c, Method::Close, token, 0), Err(Error::Busy));
        let old = handles[0];
        assert_eq!(run(&mut c, Method::Free, old, 0), Err(Error::Busy));
        run(&mut c, Method::Unbind, old, VA_START).unwrap();
        run(&mut c, Method::Free, old, 0).unwrap();
        assert_ne!(alloc(&mut c, PAGE), old);
        assert_eq!(run(&mut c, Method::Free, old, 0), Err(Error::Stale));
    }

    #[test]
    fn capacity_and_va_boundaries() {
        let mut c = context(2);
        let t = c.token();
        assert_eq!(run(&mut c, Method::AllocLocal, t, 0), Err(Error::Invalid));
        assert_eq!(
            run(&mut c, Method::AllocLocal, t, MAX_OBJECT + PAGE),
            Err(Error::Invalid)
        );
        let a = alloc(&mut c, MAX_OBJECT);
        assert_eq!(
            run(&mut c, Method::AllocGart, t, MAX_OBJECT),
            Err(Error::Busy)
        );
        let b = alloc(&mut c, PAGE);
        run(&mut c, Method::Bind, a, VA_START).unwrap();
        for v in [0, VA_END, u64::MAX, VA_START + 1] {
            assert_eq!(run(&mut c, Method::Bind, b, v), Err(Error::Invalid));
        }
        assert_eq!(
            run(&mut c, Method::Bind, b, VA_START + PAGE),
            Err(Error::Busy)
        );
        run(&mut c, Method::Bind, b, VA_END - PAGE).unwrap();
        for _ in 0..4 {
            alloc(&mut c, PAGE);
        }
        assert_eq!(run(&mut c, Method::AllocLocal, t, PAGE), Err(Error::Busy));
    }

    #[test]
    fn staging_bounds_and_commit() {
        let mut c = context(3);
        let a = alloc(&mut c, PAGE * 2);
        let x = Transfer {
            object_offset: 4097,
            staging_offset: 1,
            bytes: 4095,
        };
        let w = Wire::new(Method::Upload, a, x.word());
        c.transact(OWNER, 7, w, |action| {
            assert_eq!(
                action,
                Action::Upload {
                    handle: a,
                    transfer: x
                }
            );
            Ok(())
        })
        .unwrap();
        run(&mut c, Method::Download, a, x.word()).unwrap();
        for bad in [
            Transfer { bytes: 4096, ..x },
            Transfer { bytes: 0, ..x },
            Transfer {
                object_offset: u32::MAX,
                ..x
            },
            Transfer {
                staging_offset: u16::MAX,
                ..x
            },
        ] {
            assert_eq!(
                run(&mut c, Method::Upload, a, bad.word()),
                Err(Error::Invalid)
            );
        }
        let bind = Wire::new(Method::Bind, a, VA_START);
        assert_eq!(
            c.transact(OWNER, 7, bind, |_| Err(Error::Busy)),
            Err(Error::Busy)
        );
        assert_eq!(c.transact(OWNER, 7, bind, |_| Ok(())), Ok(0));
        assert_eq!(
            c.transact(OWNER, 7, w, |_| Err(Error::Lost)),
            Err(Error::Lost)
        );
        assert_eq!(c.transact(OWNER, 7, w, |_| panic!()), Err(Error::Lost));
    }

    #[test]
    fn rejects_wrong_route_owner_context_and_epoch() {
        let mut c = context(4);
        let mut other = context(5);
        let a = alloc(&mut c, PAGE);
        let free = Wire::new(Method::Free, a, 0);
        assert_eq!(
            other.transact(OWNER, 7, free, |_| panic!()),
            Err(Error::Stale)
        );
        assert_eq!(
            c.transact((12, 4), 7, free, |_| panic!()),
            Err(Error::Denied)
        );
        for bad in [
            Wire {
                opcode: 0x4e56_5201,
                ..free
            },
            Wire {
                args: [1 << 32 | 4, a, 0],
                ..free
            },
            Wire {
                args: [2 << 32 | 123, a, 0],
                ..free
            },
        ] {
            assert_eq!(
                c.transact(OWNER, 7, bad, |_| panic!()),
                Err(Error::Unsupported)
            );
        }
        assert_eq!(c.transact(OWNER, 8, free, |_| panic!()), Err(Error::Lost));
        let token = other.token();
        assert_eq!(run(&mut other, Method::Close, token, 0), Ok(0));
        assert_eq!(
            run(&mut other, Method::AllocGart, token, PAGE),
            Err(Error::Lost)
        );
    }
}
