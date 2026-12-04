// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! A channel's GPFIFO ring as Satin drives it from user space: entries written into
//! the ring, `GPPut` written into the channel's USERD page, and the usermode doorbell
//! rung with the work-submit token. No system call per submission: the kernel and
//! GSP-RM are involved only when the channel is made.
//!
//! Fences are 32-bit semaphores in GPU-visible memory, released by the GPU after a
//! submission and read by the CPU; payloads only grow (wrapping compare).

/// USERD (`Nvc56fControl`, clc56f.h) offsets.
pub const USERD_GP_GET: usize = 0x88;
pub const USERD_GP_PUT: usize = 0x8c;

/// The memory a ring touches. On SexOS it is the channel's mapped GPFIFO buffer,
/// USERD page and usermode doorbell (leased like any device window); in tests, a model.
pub trait Channel {
    fn write_entry(&mut self, slot: u32, entry: u64);
    fn write_userd(&mut self, offset: usize, v: u32);
    /// A failed GP_GET read must prevent slot reuse.
    fn read_userd(&mut self, offset: usize) -> Result<u32, Error>;
    /// `VOLTA_USERMODE_A.NOTIFY_CHANNEL_PENDING = token`.
    fn doorbell(&mut self, token: u32);
    /// A failed notification may already be visible after USERD publication.
    fn notify(&mut self, token: u32) -> bool { self.doorbell(token); true }
    /// Order preceding device-visible writes before the next publication (SFENCE for x86 WC mappings).
    fn barrier(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The GPU has not consumed enough entries yet.
    Full,
    BadSize,
    InvalidSegment,
    ReadFailed,
    NotificationUncertain,
}

pub struct Ring {
    entries: u32,
    put: u32,
    get: u32,
    token: u32,
}

impl Ring {
    /// `entries` must be a power of two (RM requires it for GPFIFO sizes).
    pub fn new(entries: u32, work_submit_token: u32) -> Result<Ring, Error> {
        if entries < 2 || !entries.is_power_of_two() {
            return Err(Error::BadSize);
        }
        Ok(Ring { entries, put: 0, get: 0, token: work_submit_token })
    }

    pub fn put(&self) -> u32 {
        self.put
    }

    /// Entries the GPU has not consumed; one slot always stays empty (put == get is empty).
    pub fn in_flight(&self) -> u32 {
        (self.put + self.entries - self.get) % self.entries
    }

    pub fn space(&self) -> u32 {
        self.entries - 1 - self.in_flight()
    }

    /// Reads GPGet back from USERD.
    pub fn refresh<C: Channel>(&mut self, c: &mut C) -> Result<(), Error> {
        let get = c.read_userd(USERD_GP_GET)?;
        if get >= self.entries {
            return Err(Error::ReadFailed);
        }
        self.get = get;
        Ok(())
    }

    /// Submit one mapped push-buffer segment. Invalid inputs leave the ring and USERD
    /// untouched. The caller retains ownership of all DMA mappings through completion.
    pub fn submit_push<C: Channel>(&mut self, c: &mut C, addr: u64, words: u32) -> Result<u32, Error> {
        let entry = crate::push::try_gp_entry(addr, words).ok_or(Error::InvalidSegment)?;
        self.submit(c, &[entry])
    }

    /// Queues push-buffer segments (already encoded with [`crate::push::gp_entry`]) and
    /// kicks the GPU once for all of them.
    pub fn submit<C: Channel>(&mut self, c: &mut C, segments: &[u64]) -> Result<u32, Error> {
        if segments.len() as u32 > self.space() {
            self.refresh(c)?;
            if segments.len() as u32 > self.space() {
                return Err(Error::Full);
            }
        }
        for e in segments {
            c.write_entry(self.put, *e);
            self.put = (self.put + 1) % self.entries;
        }
        c.barrier();
        c.write_userd(USERD_GP_PUT, self.put);
        c.barrier();
        if c.notify(self.token) { Ok(self.put) } else { Err(Error::NotificationUncertain) }
    }
}

/// A timeline: the CPU side of one semaphore word.
pub struct Timeline {
    pub address: u64,
    next: u32,
}

impl Timeline {
    pub fn new(address: u64) -> Timeline {
        Timeline { address, next: 1 }
    }
    /// The payload the next submission's release writes.
    pub fn advance(&mut self) -> u32 {
        let v = self.next;
        self.next = self.next.wrapping_add(1);
        v
    }
    /// Has the GPU reached `point`, given the word it last wrote?
    pub fn reached(current: u32, point: u32) -> bool {
        current.wrapping_sub(point) as i32 >= 0
    }
}
