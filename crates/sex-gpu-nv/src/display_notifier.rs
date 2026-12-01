// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Offline C67D/C67E notifier methods and decoding of a caller-synchronized
//! snapshot of Nouveau's dedicated 4 KiB VRAM sync page.
use crate::{scanout::Method, Error};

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
        match crate::rd32(page, offset).unwrap() >> 30 {
            0 => Ok(Status::NotBegun),
            1 => Ok(Status::Begun),
            2 => Ok(Status::Finished),
            _ => Err(Error::Gsp("reserved display notifier status")),
        }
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
