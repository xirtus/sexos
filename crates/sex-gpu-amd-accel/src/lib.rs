// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Radeon acceleration bring-up for RDNA 3.5 APUs, first the Radeon 8060S in
//! Strix Halo (GC 11.5.1, SDMA 6.1.1, PSP/MP0 14.0.1, SMU/MP1 14.0.1).
//!
//! The display engine lives in `sex-gpu-amd`; this crate is the other half of
//! the chip: the security processor (PSP) that takes signed firmware for every
//! other engine, the power-management firmware (SMU) that powers engines up and
//! sets clocks, and (later stages) the graphics/compute (GFX) and copy (SDMA)
//! rings that Satin's Radeon back end submits to.
//!
//! Written for SexOS from AMD's MIT-licensed headers (`psp_gfx_if.h`,
//! `amdgpu_ucode.h` layouts, `mp_13_0_2_offset.h`, `smu_v14_0_0_ppsmc.h`,
//! `gc_11_5_0_offset.h`); the Linux driver was read for the order of
//! operations only. No Linux code runs here.
//!
//! Everything goes through two traits, so the same code drives the real chip
//! from a service and a simulated chip in the host gate
//! (`scripts/amd_accel_host_gate.sh`):
//! - [`Mmio`] (shared with the display half): the register BAR (BAR 5).
//! - [`GpuMem`]: memory both the CPU and the GPU see (ring buffers, command
//!   buffers, fences), addressed by its GPU (MC) address.
#![no_std]

pub mod clear_state;
pub mod compute;
pub mod firmware;
pub mod gfx;
pub mod mes;
pub mod pm4;
pub mod psp;
pub mod ring;
pub mod sdma;
pub mod smu;
pub mod ucode;

pub use sex_gpu_amd::Mmio;

/// One IP block's register segment bases, as IP discovery reports them
/// (`base_address[]` of the block's instance 0), in dwords.
///
/// AMD headers give each register as (`BASE_IDX`, dword offset); its byte
/// offset in the register BAR is `(segment[BASE_IDX] + offset) * 4`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Segments(pub [u32; 6]);

impl Segments {
    /// Byte offset in the register BAR of the register at `(idx, dword)`.
    pub const fn reg(&self, idx: usize, dword: u32) -> u32 {
        (self.0[idx] + dword) * 4
    }
    /// Absolute dword offset (Linux `SOC15_REG_OFFSET`), what PM4 packets and
    /// firmware tables name registers by.
    pub const fn abs(&self, idx: usize, dword: u32) -> u32 {
        self.0[idx] + dword
    }
}

/// Linux `adev->usec_timeout` (`AMDGPU_MAX_USEC_TIMEOUT`, 100 ms): polls of
/// 1 us the GFX, SDMA and MES bring-up waits allow.
pub const USEC_TIMEOUT: u32 = 100_000;

/// Memory the CPU writes and the GPU (or its microcontrollers) reads, addressed
/// by GPU (MC) address. On an APU this is the carve-out ("VRAM") or GART-mapped
/// system memory.
pub trait GpuMem {
    fn write(&mut self, gpu_addr: u64, bytes: &[u8]);
    fn read(&mut self, gpu_addr: u64, out: &mut [u8]);
    /// Make CPU writes visible to the GPU (HDP flush when the memory is reached
    /// through the BAR). No-op where the mapping is coherent.
    fn flush(&mut self) {}
    /// Drop stale CPU-side copies before reading what the GPU wrote (HDP
    /// invalidate). No-op where the mapping is coherent.
    fn invalidate(&mut self) {}

    fn write_u32(&mut self, gpu_addr: u64, v: u32) {
        self.write(gpu_addr, &v.to_le_bytes());
    }
    fn read_u32(&mut self, gpu_addr: u64) -> u32 {
        let mut b = [0u8; 4];
        self.read(gpu_addr, &mut b);
        u32::from_le_bytes(b)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A register or fence never reached the wanted value within the budget.
    Timeout(u32),
    /// The PSP's trusted OS is not running (the platform firmware should have
    /// started it before the OS boots, on every APU).
    SosNotAlive,
    /// The PSP refused a command: (command id, status from its response).
    Psp { cmd: u32, status: u32 },
    /// The SMU answered a message with an error: (message, response code).
    Smu { msg: u32, resp: u32 },
    /// A firmware file is shorter than its header says, or the header is of a
    /// kind this code does not know.
    BadFirmware,
    /// An address or size breaks an alignment rule the firmware imposes.
    Align,
    BadArgument,
    /// A ring has no room: the engine has not read far enough yet.
    RingFull,
    /// MES answered an API frame (fence moved) without setting its status.
    Mes { opcode: u32 },
}

/// Poll until `reg & mask == want`. `budget` counts reads, so tests are
/// deterministic and a dead device can never hang the service.
pub fn wait_reg(m: &mut impl Mmio, reg: u32, mask: u32, want: u32, budget: u32) -> Result<u32, Error> {
    for _ in 0..budget.max(1) {
        let v = m.read(reg);
        if v & mask == want {
            return Ok(v);
        }
    }
    Err(Error::Timeout(reg))
}
