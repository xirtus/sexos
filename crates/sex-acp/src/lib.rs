// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! AMD's Audio Coprocessor (ACP): the audio block of Ryzen laptop chips from
//! Rembrandt on (ACP 6.x) through Strix and Strix Halo (ACP 7.0, PCI `1022:15e2`
//! revision `0x70`, as in the ASUS TUF A14).
//!
//! On these laptops the speakers, headphone jack and built-in microphones are not
//! behind an HD Audio codec. They hang off the ACP in one of two ways, which
//! firmware states in the ACP's pin configuration register:
//!
//! - digital microphones on the ACP's own PDM inputs (most Ryzen laptops), read by
//!   the "wake on voice" (WOV) block's DMA into a ring in system memory, and
//! - SoundWire links to codecs and amplifiers (the A14: one Realtek RT721 holds the
//!   speakers, the jack and the microphones).
//!
//! This crate is the hardware-independent core Bell uses:
//!
//! - [`regs`]: register offsets and bits of the ACP's MMIO (BAR0).
//! - [`Mmio`]: the narrow window Bell implements over its leased view.
//! - [`Acp`]: power the block on, reset it, read which pins carry what
//!   ([`Pins`]), turn its interrupts on, and back off again.
//! - [`sdw`]: the SoundWire managers: start a link, read and write peripheral
//!   registers (paged for SDCA), ping, and number the peripherals.
//! - [`stream`]: a stream on a link: manager and peripheral data ports placed in
//!   the frame, bank switches, prepare and enable.
//! - [`sdca`]: the SoundWire audio class: control addresses, 16-bit writes,
//!   function status and firmware init tables, mute, volume, power domains.
//! - [`dma`]: the SoundWire audio DMA: a ring per manager port, its page table,
//!   start, stop, position and period interrupt.
//! - [`pdm`]: capture from the digital microphones: the address translation table,
//!   the ring, start and stop, the position counter and the period interrupt.
//!
//! `no_std`, never allocates, and tested on the host against a register model
//! (`tests/model.rs`). Register facts come from AMD's register header
//! (`acp63_chip_offset_byte.h`, AMD, GPL-2.0-or-later) and AMD's SOF platform code
//! (BSD-3-Clause); Linux's `sound/soc/amd/ps/` was read for the order of steps only.
#![no_std]

pub mod dma;
pub mod pdm;
pub mod sdw;
pub mod stream;
pub mod regs;
pub mod sdca;

mod acp;
pub use acp::{Acp, Error, Generation, Pins};

/// 32-bit access to the ACP's register BAR. Offsets are bytes from BAR0.
pub trait Mmio {
    fn read(&mut self, offset: u32) -> u32;
    fn write(&mut self, offset: u32, value: u32);
    /// Waits at least `us` microseconds between polls.
    fn delay_us(&mut self, us: u32);
}

/// Polls until `done(read(offset))`, at most `tries` reads `step_us` apart. A dead
/// block (all ones, or never ready) ends in [`Error::Timeout`], never a hang.
pub(crate) fn poll(mmio: &mut impl Mmio, offset: u32, tries: u32, step_us: u32, done: impl Fn(u32) -> bool) -> Result<u32, Error> {
    for _ in 0..tries {
        let v = mmio.read(offset);
        if done(v) { return Ok(v); }
        mmio.delay_us(step_us);
    }
    Err(Error::Timeout(offset))
}
