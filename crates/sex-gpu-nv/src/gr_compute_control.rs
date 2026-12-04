// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! One bounded no-dispatch control on an admitted private GR channel.

use crate::{
    compute_owned::{
        COMMAND_BYTES, FENCE_OFFSET as FENCE, PAGE, PUSH_OFFSET as PUSH, RING_OFFSET as RING,
    },
    compute_probe,
    copy_userd::CopyUserd,
    graphics_probe::GraphicsFencePacket,
    Dma, Error, Mmio,
};
use core::sync::atomic::{fence, Ordering};
const COMPUTE_TOKEN: u32 = 0xc7c0_0001;
const GRAPHICS_TOKEN: u32 = 0xc797_0001;

#[derive(Clone, Copy)]
pub(crate) enum ControlKind {
    Compute,
    Graphics,
}

impl ControlKind {
    fn token(self) -> u32 {
        match self {
            Self::Compute => COMPUTE_TOKEN,
            Self::Graphics => GRAPHICS_TOKEN,
        }
    }
}
pub const CONTROL_FENCE_GUARD: u32 = 0x513b_a710;

pub type ComputeControl<'a> = GrControl<'a>;

pub struct GrControl<'a> {
    token: u32,
    command: Dma<'a>,
    userd: CopyUserd<'a>,
}

/// Raw values from one validated control poll.
#[derive(Debug, PartialEq, Eq)]
pub struct GrControlSample {
    pub gp_get: u32,
    pub gp_put: u32,
    pub fence: u32,
    pub guard: u32,
    pub completed: bool,
}

impl<'a> GrControl<'a> {
    /// The caller owns the live GR command mapping and has authenticated
    /// the class-specific RM object, CHID, USERD slot and doorbell before entering.
    pub(crate) unsafe fn publish(
        mmio: &mut impl Mmio,
        command: &'a mut Dma<'_>,
        userd: CopyUserd<'a>,
        base: u64,
        kind: ControlKind,
    ) -> Result<Self, Error> {
        userd.require_fresh(mmio)?;
        stage(command, base, kind)?;
        let command = Dma::new(command.cpu, command.bus);
        let mut userd = userd;
        unsafe { userd.publish_and_notify(mmio, 1)? };
        Ok(Self {
            token: kind.token(),
            command,
            userd,
        })
    }

    pub fn fence_token(&self) -> u32 {
        self.token
    }

    /// Observe the staged slot zero.
    pub fn ring_entry(&self) -> u64 {
        u64::from(read_word(&self.command, RING))
            | (u64::from(read_word(&self.command, RING + 4)) << 32)
    }

    /// Return true only when the FIFO consumed the entry and this GR
    /// packet released the exact payload into its private fence word.
    pub fn completed(&self, mmio: &mut impl Mmio) -> Result<bool, Error> {
        Ok(self.sample(mmio)?.completed)
    }

    /// Collect the raw values used to decide completion in this poll.
    pub fn sample(&self, mmio: &mut impl Mmio) -> Result<GrControlSample, Error> {
        let (gp_get, gp_put) = self.userd.indices_at(mmio, 1)?;
        let payload = read_word(&self.command, FENCE);
        if payload == self.token {
            fence(Ordering::Acquire);
        }
        let guard = read_word(&self.command, FENCE + 4);
        if (payload != 0 && payload != self.token) || guard != CONTROL_FENCE_GUARD {
            return Err(Error::Gsp("unexpected GR control fence contents"));
        }
        Ok(GrControlSample {
            gp_get, gp_put, fence: payload, guard,
            completed: gp_get == gp_put && payload == self.token,
        })
    }
}

fn read_word(command: &Dma<'_>, offset: usize) -> u32 {
    let ptr = unsafe { command.cpu.as_ptr().add(offset).cast::<u32>() };
    u32::from_le(unsafe { ptr.read_volatile() })
}

fn stage(command: &mut Dma<'_>, base: u64, kind: ControlKind) -> Result<(), Error> {
    if command.len() != COMMAND_BYTES
        || command.cpu.as_ptr().align_offset(8) != 0
        || base == 0
        || base % PAGE as u64 != 0
        || base > (1 << 40) - command.len() as u64
    {
        return Err(Error::Gsp("invalid GR control command backing"));
    }
    if read_word(command, FENCE) != 0
        || read_word(command, FENCE + 4) != 0
        || read_word(command, RING) != 0
        || read_word(command, RING + 4) != 0
    {
        return Err(Error::Gsp("GR control backing is not initially empty"));
    }
    let compute;
    let graphics;
    let (words, entry): (&[u32], u64) = match kind {
        ControlKind::Compute => {
            compute = compute_probe::control_packet(base + FENCE as u64, kind.token())
                .map_err(|_| Error::Gsp("cannot encode C7C0 control packet"))?;
            let entry = sex_satin::push::try_gp_entry(base + PUSH as u64, compute.len() as u32)
                .ok_or(Error::Gsp("cannot encode C7C0 control GPFIFO entry"))?;
            (&compute, entry)
        }
        ControlKind::Graphics => {
            let push = base + PUSH as u64;
            let fence = base + FENCE as u64;
            graphics = GraphicsFencePacket::encode(
                push,
                push..push + PAGE as u64,
                fence,
                fence..fence + PAGE as u64,
                kind.token(),
            )?;
            (graphics.words(), graphics.ring_entry())
        }
    };
    for (bytes, word) in command.cpu[PUSH..PUSH + words.len() * 4]
        .chunks_exact_mut(4)
        .zip(words)
    {
        bytes.copy_from_slice(&word.to_le_bytes());
    }
    command.cpu[FENCE + 4..FENCE + 8].copy_from_slice(&CONTROL_FENCE_GUARD.to_le_bytes());
    command.cpu[RING..RING + 8].copy_from_slice(&entry.to_le_bytes());
    fence(Ordering::SeqCst);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(8))]
    struct Aligned<const N: usize>([u8; N]);

    #[derive(Default)]
    struct Io {
        bell: Option<(u32, u32)>,
        lose_after_bell: bool,
    }

    impl Mmio for Io {
        fn read(&mut self, register: u32) -> u32 {
            assert_eq!(register, crate::regs::PMC_BOOT_0);
            if self.lose_after_bell && self.bell.is_some() {
                u32::MAX
            } else {
                0x1740_00a1
            }
        }

        fn write(&mut self, register: u32, value: u32) {
            assert!(self.bell.replace((register, value)).is_none());
        }
    }

    fn write_word(ptr: *mut u8, offset: usize, value: u32) {
        unsafe { ptr.add(offset).cast::<u32>().write_volatile(value.to_le()) };
    }

    #[test]
    fn exact_c7c0_control_and_single_packet_length() {
        let mut bytes = Aligned([0; COMMAND_BYTES]);
        let mut dma = Dma::new(&mut bytes.0, 0x5100_0000);
        stage(&mut dma, 0x0060_0000, ControlKind::Compute).unwrap();
        let packet: [u32; 8] = core::array::from_fn(|i| read_word(&dma, PUSH + 4 * i));
        assert_eq!(
            packet,
            [
                0x2001_2000,
                0x0000_c7c0,
                0x8000_20a6,
                0x2004_26c0,
                0,
                0x0060_6000,
                COMPUTE_TOKEN,
                0x1000_0000,
            ]
        );
        assert_eq!(read_word(&dma, RING), 0x0060_5000);
        assert_eq!(read_word(&dma, RING + 4), 8 << 10);
        assert_eq!(read_word(&dma, FENCE), 0);
        assert_eq!(read_word(&dma, FENCE + 4), CONTROL_FENCE_GUARD);
        assert!(stage(&mut dma, 0x0060_0000, ControlKind::Compute).is_err());
    }

    #[test]
    fn graphics_control_publishes_one_c797_packet_and_rejects_compute_token() {
        let mut command = Aligned([0; COMMAND_BYTES]);
        let mut userd = Aligned([0; PAGE]);
        let mut io = Io::default();
        let mut command = Dma::new(&mut command.0, 0x5100_0000);
        let mut userd = Dma::new(&mut userd.0, 0x5200_0000);
        let slot = unsafe { CopyUserd::borrow_coherent(&mut userd, 32, 0x10020) }.unwrap();
        let mut control = unsafe {
            GrControl::publish(
                &mut io,
                &mut command,
                slot,
                0x0060_0000,
                ControlKind::Graphics,
            )
        }
        .unwrap();
        let packet: [u32; crate::graphics_probe::PACKET_WORDS] =
            core::array::from_fn(|i| read_word(&control.command, PUSH + 4 * i));
        assert_eq!(
            packet,
            [
                0x2001_0000,
                0xc797,
                0x2001_0040,
                0,
                0x2005_0056,
                GRAPHICS_TOKEN,
                0,
                0x0060_6000,
                0,
                0x2000,
            ]
        );
        assert_eq!(control.ring_entry().to_le_bytes(), [0x00, 0x50, 0x60, 0x00, 0, 0x28, 0, 0]);
        assert!(control.command.cpu[RING + 8..].iter().all(|&byte| byte == 0));
        assert_eq!(io.bell, Some((0xbb0090, 0x10020)));
        let ptr = control.command.cpu.as_mut_ptr();
        write_word(ptr, FENCE, GRAPHICS_TOKEN);
        assert_eq!(control.completed(&mut io), Ok(false));
        control.userd.simulate_coherent_get(1);
        assert_eq!(control.sample(&mut io), Ok(GrControlSample {
            gp_get: 1, gp_put: 1, fence: GRAPHICS_TOKEN, guard: CONTROL_FENCE_GUARD, completed: true,
        }));
        write_word(ptr, FENCE, COMPUTE_TOKEN);
        assert!(control.completed(&mut io).is_err());
        write_word(ptr, FENCE, GRAPHICS_TOKEN);
        write_word(ptr, FENCE + 4, 0);
        assert!(control.completed(&mut io).is_err());
    }

    #[test]
    fn refuses_stale_userd_or_fence_without_notification() {
        let mut command = Aligned([0; COMMAND_BYTES]);
        let mut userd = Aligned([0; PAGE]);
        let mut io = Io::default();
        let mut command = Dma::new(&mut command.0, 0x5100_0000);
        let mut userd = Dma::new(&mut userd.0, 0x5200_0000);
        write_word(userd.cpu.as_mut_ptr(), 0x8c, 1);
        let slot = unsafe { CopyUserd::borrow_coherent(&mut userd, 32, 32) }.unwrap();
        assert!(unsafe {
            ComputeControl::publish(
                &mut io,
                &mut command,
                slot,
                0x0060_0000,
                ControlKind::Compute,
            )
        }
        .is_err());
        assert_eq!(read_word(&command, RING), 0);
        write_word(userd.cpu.as_mut_ptr(), 0x8c, 0);
        write_word(command.cpu.as_mut_ptr(), FENCE, COMPUTE_TOKEN);
        let slot = unsafe { CopyUserd::borrow_coherent(&mut userd, 32, 32) }.unwrap();
        assert!(unsafe {
            ComputeControl::publish(
                &mut io,
                &mut command,
                slot,
                0x0060_0000,
                ControlKind::Compute,
            )
        }
        .is_err());
        assert_eq!(io.bell, None);
        assert_eq!(read_word(&userd, 0x8c), 0);
    }

    #[test]
    fn completion_requires_fifo_and_exact_fence_with_untouched_guard() {
        let mut command = Aligned([0; COMMAND_BYTES]);
        let mut userd = Aligned([0; PAGE]);
        let mut io = Io::default();
        let mut command = Dma::new(&mut command.0, 0x5100_0000);
        let mut userd = Dma::new(&mut userd.0, 0x5200_0000);
        let slot = unsafe { CopyUserd::borrow_coherent(&mut userd, 32, 32) }.unwrap();
        let mut control = unsafe {
            ComputeControl::publish(
                &mut io,
                &mut command,
                slot,
                0x0060_0000,
                ControlKind::Compute,
            )
        }
        .unwrap();
        assert_eq!(io.bell, Some((0xbb0090, 32)));
        assert_eq!(control.ring_entry(), 0x0000_2000_0060_5000);
        assert_eq!(read_word(&control.command, FENCE + 4), CONTROL_FENCE_GUARD);
        assert_eq!(control.userd.snapshot_indices(&mut io), Ok((0, 1)));
        assert_eq!(control.completed(&mut io), Ok(false));
        write_word(control.command.cpu.as_mut_ptr(), FENCE, COMPUTE_TOKEN);
        assert_eq!(control.completed(&mut io), Ok(false));
        control.userd.simulate_coherent_get(1);
        assert_eq!(control.userd.snapshot_indices(&mut io), Ok((1, 1)));
        assert_eq!(control.sample(&mut io), Ok(GrControlSample {
            gp_get: 1, gp_put: 1, fence: COMPUTE_TOKEN, guard: CONTROL_FENCE_GUARD,
            completed: true,
        }));
        write_word(control.command.cpu.as_mut_ptr(), FENCE, COMPUTE_TOKEN ^ 1);
        assert!(control.completed(&mut io).is_err());
        write_word(control.command.cpu.as_mut_ptr(), FENCE, COMPUTE_TOKEN);
        write_word(control.command.cpu.as_mut_ptr(), FENCE + 4, 0);
        assert!(control.completed(&mut io).is_err());
    }

    #[test]
    fn posted_doorbell_loss_leaves_ring_and_put_armed() {
        let mut command = Aligned([0; COMMAND_BYTES]);
        let mut userd = Aligned([0; PAGE]);
        let mut io = Io {
            lose_after_bell: true,
            ..Io::default()
        };
        let mut command = Dma::new(&mut command.0, 0x5100_0000);
        let mut userd = Dma::new(&mut userd.0, 0x5200_0000);
        let slot = unsafe { CopyUserd::borrow_coherent(&mut userd, 32, 32) }.unwrap();
        let error = unsafe {
            ComputeControl::publish(
                &mut io,
                &mut command,
                slot,
                0x0060_0000,
                ControlKind::Compute,
            )
        }
        .err();
        assert_eq!(error, Some(Error::Gsp("GA104 became unreachable during copy publication")));
        assert_eq!(io.bell, Some((0xbb0090, 32)));
        assert_eq!(read_word(&userd, 0x88), 0);
        assert_eq!(read_word(&userd, 0x8c), 1);
        assert_eq!(read_word(&command, RING), 0x0060_5000);
        assert_eq!(read_word(&command, FENCE), 0);
        assert_eq!(read_word(&command, FENCE + 4), CONTROL_FENCE_GUARD);
    }
}
