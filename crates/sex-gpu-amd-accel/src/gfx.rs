// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The GFX 11 graphics block (GC): bring-up after PSP has the firmware.
//!
//! Register offsets are dwords from AMD's MIT-licensed GC 11 headers
//! (`gc_11_5_0_offset.h`, and the GC 11.0.1-family RLC bootload status the
//! APUs use), each with the GC segment it sits in.

use crate::firmware::LoadList;
use crate::psp::{Delay, Psp};
use crate::smu::Smu;
use crate::{Error, GpuMem, Mmio, Segments};

pub mod reg {
    /// CP_STAT: 0 once every command-processor block is idle (segment 0).
    pub const CP_STAT: (usize, u32) = (0, 0x0f40);
    /// RLC_RLCS_BOOTLOAD_STATUS on GC 11.0.1/11.0.4/11.5.x/11.7.x APUs
    /// (segment 1).
    pub const RLC_BOOTLOAD_STATUS: (usize, u32) = (1, 0x4e7e);
    pub const BOOTLOAD_COMPLETE: u32 = 1 << 31;
    pub const GFX_INIT_DONE: u32 = 1 << 0;
}

/// Wait until the RLC says every graphics firmware is booted and the CP is
/// idle. `budget` polls, `poll_us` apart.
pub fn wait_autoload(m: &mut impl Mmio, gc: Segments, d: &mut impl Delay, budget: u32, poll_us: u32) -> Result<(), Error> {
    let cp = gc.reg(reg::CP_STAT.0, reg::CP_STAT.1);
    let boot = gc.reg(reg::RLC_BOOTLOAD_STATUS.0, reg::RLC_BOOTLOAD_STATUS.1);
    for _ in 0..budget.max(1) {
        if m.read(cp) == 0 && m.read(boot) & reg::BOOTLOAD_COMPLETE != 0 {
            return Ok(());
        }
        d.delay_us(poll_us);
    }
    Err(Error::Timeout(boot))
}

/// Where each image of a [`LoadList`] landed in the TMR, in list order.
pub type Placed = [u64; crate::firmware::MAX_PARTS];

/// Load every image through PSP. Each is copied into `staging` (page aligned,
/// at least [`LoadList::largest`] bytes) first; PSP copies it into the TMR
/// before it answers, so one staging buffer serves them all. Images the
/// platform firmware holds (IFWI) go with address 0.
pub fn load_firmware(psp: &mut Psp, m: &mut impl Mmio, mem: &mut impl GpuMem, d: &mut impl Delay, staging: u64, staging_len: u32, list: &LoadList) -> Result<Placed, Error> {
    if staging % crate::psp::PAGE != 0 {
        return Err(Error::Align);
    }
    if list.largest() > staging_len {
        return Err(Error::BadArgument);
    }
    let mut placed = [0u64; crate::firmware::MAX_PARTS];
    for (i, part) in list.iter().enumerate() {
        let addr = match part.bytes {
            Some(b) => {
                mem.write(staging, b);
                staging
            }
            None => 0,
        };
        placed[i] = psp.load_ip_fw_any(m, mem, d, addr, part.size(), part.fw_type)?;
    }
    Ok(placed)
}

/// The whole GFX power-up on a PSP-loading APU, in the order the hardware
/// wants: firmware through PSP, then PMFW lets the IMU power GFX up, then the
/// RLC boots the command processors.
pub fn power_up(psp: &mut Psp, smu: &mut Smu, m: &mut impl Mmio, mem: &mut impl GpuMem, d: &mut impl Delay, gc: Segments, staging: u64, staging_len: u32, list: &LoadList) -> Result<Placed, Error> {
    let placed = load_firmware(psp, m, mem, d, staging, staging_len, list)?;
    smu.power_up_gfx_by_imu(m, d)?;
    // Linux: usec_timeout (100 ms) polls, 1 us apart.
    wait_autoload(m, gc, d, 100_000, 1)?;
    Ok(placed)
}
