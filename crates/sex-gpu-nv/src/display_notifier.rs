// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! C67D/C67E notifier methods, record decoding, and CPU access to an owned
//! VRAM sync page through the GA104 instance-memory aperture.
use crate::{layout::Range, pramin, scanout::Method, Error, Mmio};

/// Write these sixteen bytes to the selected idle record and establish GPU
/// visibility before each submission, including reuse for the second core update.
pub const NOT_BEGUN_RECORD: [u8; 16] = [0; 16];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    NotBegun,
    Begun,
    Finished,
}

#[derive(Clone, Copy)]
pub enum Record {
    Core,
    Window { id: u8, alternate: bool },
}

impl Record {
    pub fn offset(self) -> Result<usize, Error> {
        match self {
            Self::Core => Ok(0),
            Self::Window { id, alternate } if id < 8 => {
                Ok(0x40 * (1 + usize::from(id)) + 0x20 + 0x10 * usize::from(alternate))
            }
            _ => Err(Error::Gsp("invalid display notifier window")),
        }
    }

    /// Decode a little-endian CPU-visible snapshot. The caller must perform
    /// fresh synchronized reads from the live GPU backing when polling.
    pub fn status(self, page: &[u8]) -> Result<Status, Error> {
        if page.len() != 4096 {
            return Err(Error::Gsp("expected complete display sync page"));
        }
        let offset = self.offset()?;
        status_word(crate::rd32(page, offset).unwrap())
    }
}

fn status_word(word: u32) -> Result<Status, Error> {
    match word >> 30 {
        0 => Ok(Status::NotBegun),
        1 => Ok(Status::Begun),
        2 => Ok(Status::Finished),
        _ => Err(Error::Gsp("reserved display notifier status")),
    }
}

#[derive(Debug)]
pub struct SyncPage { extent: Range }

impl SyncPage {
    pub(crate) fn new(extent: Range) -> Self { Self { extent } }
    pub fn extent(&self) -> Range { self.extent }

    /// Capture the core notifier record from its owned VRAM page for a
    /// stopped diagnostic. Reading through PRAMIN avoids a stale CPU shadow.
    ///
    /// # Safety
    /// The caller holds this GPU epoch and the PRAMIN selector.
    pub unsafe fn core_words(&self, m: &mut impl Mmio) -> Result<[u32; 4], Error> {
        unsafe { self.record_words(m, Record::Core) }
    }

    /// Read one pinned core or window notifier record through the live VRAM
    /// aperture after a failed commit, without resetting or retiring it.
    /// # Safety
    /// The caller holds this GPU epoch and the PRAMIN selector.
    pub unsafe fn record_words(&self, m: &mut impl Mmio, record: Record) -> Result<[u32; 4], Error> {
        let address = self.extent.addr + record.offset()? as u64;
        pramin::with_window(m, address, |m, base| {
            Ok([0, 4, 8, 12].map(|offset| m.read(base + offset)))
        })
    }

    /// Reset and verify a specific notification record.
    ///
    /// # Safety
    /// Hold the exclusive PRAMIN selector and keep the allocation pinned.
    /// Verify the GPU has released the selected record before overwriting it.
    pub unsafe fn reset(&self, m: &mut impl Mmio, record: Record) -> Result<(), Error> {
        let address = self.extent.addr + record.offset()? as u64;
        pramin::with_window(m, address, |m, base| {
            for offset in [0, 4, 8, 12] { m.write(base + offset, 0); }
            if [0, 4, 8, 12].into_iter().all(|offset| m.read(base + offset) == 0) {
                Ok(())
            } else {
                Err(Error::Gsp("display notifier reset readback mismatch"))
            }
        })
    }

    /// Read the status directly from VRAM without reusing a CPU snapshot.
    ///
    /// # Safety
    /// This device and its exclusive PRAMIN selector must match the pinned
    /// sync page. The caller keeps the page owned through completion.
    pub unsafe fn status(&self, m: &mut impl Mmio, record: Record) -> Result<Status, Error> {
        let address = self.extent.addr + record.offset()? as u64;
        pramin::with_window(m, address, |m, offset| status_word(m.read(offset)))
    }
}

/// Bind this handle on the core channel before the first notified update.
pub fn core_context(handle: u32) -> Result<Method, Error> {
    if handle == 0 {
        return Err(Error::Gsp("missing core notifier context"));
    }
    Ok(Method(0x208, handle))
}

/// Insert arm immediately before interlocks + UPDATE and disarm immediately
/// after UPDATE, before kicking. The window-owner update uses window_mask=0;
/// wait for FINISHED before resetting this same record for the interlocked update.
pub fn core_update(window_mask: u8) -> [Method; 5] {
    [
        Method(0x20c, 0x1000),
        Method(0x218, 0),
        Method(0x21c, u32::from(window_mask)),
        Method(0x200, 1),
        Method(0x20c, 0),
    ]
}

/// Register on the window channel before its UPDATE. Nouveau uses WRITE and
/// waits for BEGUN on the selected alternating record.
pub fn window_arm(handle: u32, id: u8, alternate: bool) -> Result<[Method; 2], Error> {
    if handle == 0 {
        return Err(Error::Gsp("missing window notifier context"));
    }
    let offset = Record::Window { id, alternate }.offset()? as u32;
    Ok([Method(0x21c, handle), Method(0x220, offset)])
}
