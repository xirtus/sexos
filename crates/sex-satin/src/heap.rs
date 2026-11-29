// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! GPU memory as Vulkan sees it: heaps carved out of address ranges that sexgpu-nv
//! leases to a program, sub-allocated here in user space without a system call.
//!
//! The RTX 3070 Laptop has 8 GiB of VRAM. Satin exposes three memory types:
//! device-local (VRAM, not mapped), host-visible coherent system memory (pinned pages
//! the GPU reads through the IOMMU), and device-local + host-visible (VRAM seen through
//! BAR1; all of it when resizable BAR is on, otherwise a 256 MiB window).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Vram,
    Sysmem,
    VramMapped,
}

impl Kind {
    /// `VkMemoryPropertyFlags`: DEVICE_LOCAL 1, HOST_VISIBLE 2, HOST_COHERENT 4, HOST_CACHED 8.
    pub fn vk_flags(self) -> u32 {
        match self {
            Kind::Vram => 0x1,
            Kind::Sysmem => 0x2 | 0x4 | 0x8,
            Kind::VramMapped => 0x1 | 0x2 | 0x4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    OutOfMemory,
    BadAlign,
    TooFragmented,
    NotAllocated,
}

const SLOTS: usize = 128;

/// First-fit allocator over `[base, base + size)` with coalescing frees. Fixed
/// capacity, no heap: it runs inside the driver library of any program.
pub struct Heap {
    pub kind: Kind,
    pub base: u64,
    pub size: u64,
    free: [(u64, u64); SLOTS],
    n: usize,
    used: u64,
}

impl Heap {
    pub fn new(kind: Kind, base: u64, size: u64) -> Heap {
        let mut free = [(0, 0); SLOTS];
        free[0] = (base, size);
        Heap { kind, base, size, free, n: 1, used: 0 }
    }

    pub fn used(&self) -> u64 {
        self.used
    }

    pub fn alloc(&mut self, size: u64, align: u64) -> Result<u64, Error> {
        if size == 0 || !align.is_power_of_two() {
            return Err(Error::BadAlign);
        }
        let size = (size + 255) & !255;
        let mut fragmented = false;
        for i in 0..self.n {
            let (start, len) = self.free[i];
            let at = (start + align - 1) & !(align - 1);
            let pad = at - start;
            if pad + size > len {
                continue;
            }
            let tail = (at + size, len - pad - size);
            // A split needs a new slot: check before touching the free list.
            if pad > 0 && tail.1 > 0 && self.n == SLOTS {
                fragmented = true;
                continue;
            }
            match (pad > 0, tail.1 > 0) {
                (false, false) => self.remove(i),
                (false, true) => self.free[i] = tail,
                (true, false) => self.free[i] = (start, pad),
                (true, true) => {
                    self.free[i] = (start, pad);
                    self.insert(i + 1, tail)?;
                }
            }
            self.used += size;
            return Ok(at);
        }
        Err(if fragmented { Error::TooFragmented } else { Error::OutOfMemory })
    }

    pub fn free(&mut self, at: u64, size: u64) -> Result<(), Error> {
        let size = (size + 255) & !255;
        if at < self.base || at + size > self.base + self.size {
            return Err(Error::NotAllocated);
        }
        let i = self.free[..self.n].iter().position(|f| f.0 > at).unwrap_or(self.n);
        if i > 0 && self.free[i - 1].0 + self.free[i - 1].1 > at {
            return Err(Error::NotAllocated);
        }
        if i < self.n && at + size > self.free[i].0 {
            return Err(Error::NotAllocated);
        }
        let merge_prev = i > 0 && self.free[i - 1].0 + self.free[i - 1].1 == at;
        let merge_next = i < self.n && at + size == self.free[i].0;
        match (merge_prev, merge_next) {
            (true, true) => {
                self.free[i - 1].1 += size + self.free[i].1;
                self.remove(i);
            }
            (true, false) => self.free[i - 1].1 += size,
            (false, true) => self.free[i] = (at, size + self.free[i].1),
            (false, false) => self.insert(i, (at, size))?,
        }
        self.used -= size;
        Ok(())
    }

    fn remove(&mut self, i: usize) {
        self.free.copy_within(i + 1..self.n, i);
        self.n -= 1;
    }

    fn insert(&mut self, i: usize, r: (u64, u64)) -> Result<(), Error> {
        if self.n == SLOTS {
            return Err(Error::TooFragmented);
        }
        self.free.copy_within(i..self.n, i + 1);
        self.free[i] = r;
        self.n += 1;
        Ok(())
    }
}
