// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! R535 OS framebuffer console matching. Caller supplies the complete boot
//! framebuffer response in CPU physical addresses, before BAR remapping.
//! This describes OS consoles only. It cannot attest to all GPU allocations.
use crate::Error;

#[derive(Clone, Copy, Debug)]
pub struct BootFramebuffer {
    pub physical_base: u64,
    pub pitch_bytes: u64,
    pub height: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootConsole {
    bytes: u64,
}

impl BootConsole {
    pub fn bytes(self) -> u64 { self.bytes }

    /// Match the framebuffer BAR and instance-memory BAR + 16 MiB exactly,
    /// as in NVIDIA R535 os_get_screen_info. None means the inventory is
    /// unavailable. An explicitly complete empty slice is valid.
    pub fn from_inventory(bar1: u64, bar_inst: u64, complete: Option<&[BootFramebuffer]>)
        -> Result<Self, Error>
    {
        let frames = complete.ok_or(Error::Gsp("boot framebuffer inventory missing"))?;
        if bar1 == 0 || bar_inst == 0 { return Err(Error::Gsp("missing console BAR")); }
        let legacy = bar_inst.checked_add(16 << 20).ok_or(Error::Gsp("invalid console BAR"))?;
        let mut matched_base = None;
        let mut bytes = 0;
        for frame in frames {
            let size = frame.pitch_bytes.checked_mul(frame.height)
                .ok_or(Error::Gsp("invalid boot framebuffer size"))?;
            if size == 0 || frame.physical_base == 0 || frame.physical_base.checked_add(size - 1).is_none() {
                return Err(Error::Gsp("invalid boot framebuffer extent"));
            }
            if frame.physical_base != bar1 && frame.physical_base != legacy { continue; }
            if matched_base.is_some_and(|base| base != frame.physical_base) {
                return Err(Error::Gsp("multiple NVIDIA boot console apertures"));
            }
            matched_base = Some(frame.physical_base);
            let rounded = size.checked_next_multiple_of(65536)
                .ok_or(Error::Gsp("boot console reservation overflow"))?;
            bytes = bytes.max(rounded);
        }
        Ok(Self { bytes })
    }
}
