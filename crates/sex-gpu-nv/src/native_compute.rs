// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! One scalar storage buffer and the pinned Mesa SM86 add-one module.
//!
//! The device owner supplies an exclusive contiguous coherent DMA reservation.
//! Allocate, map the little-endian input, and stage the module. Install the eight
//! command mappings and scratch extent in the same fresh channel VAS. Transfer
//! the command DMA to the channel owner, retain scratch and call
//! `ChannelContextOwner::submit_add_one` with the plan and scratch lease. The returned
//! `ShaderLaunch` is a one-shot software fence: poll its sample for completion
//! and output. The Mesa QMD has no semaphore release. A timeout leaves the
//! channel and all allocations pinned.

use crate::{
    compute_owned::{
        ComputePages, PreparedPlan, ScratchPages, COMMAND_BYTES, MAX_DIAGNOSTIC_SLM_BYTES,
        SLM_TPC_STRIDE,
    },
    Dma, Error,
};

const COMMAND_VA: u64 = 0x0060_0000;
const SCRATCH_VA: u64 = 0x0080_0000;

pub struct AddOneBuffer<'a> {
    command: Dma<'a>,
    scratch: ScratchPages<'a>,
}

impl<'a> AddOneBuffer<'a> {
    /// Suballocate command/storage and per-TPC scratch from a coherent arena.
    /// Return the unused tail to the allocator. No channel is modified here.
    pub fn allocate(arena: Dma<'a>, tpc_count: u32) -> Result<(Self, Dma<'a>), Error> {
        let scratch_bytes = (tpc_count as usize)
            .checked_mul(SLM_TPC_STRIDE)
            .filter(|n| (1..=MAX_DIAGNOSTIC_SLM_BYTES).contains(n))
            .ok_or(Error::Gsp("invalid native compute TPC count"))?;
        let required = COMMAND_BYTES + scratch_bytes;
        if arena.len() < required {
            return Err(Error::BufferTooSmall {
                need: required,
                have: arena.len(),
            });
        }
        if arena.bus == 0
            || arena.bus % 4096 != 0
            || arena
                .bus
                .checked_add(arena.len() as u64)
                .is_none_or(|end| end > 1 << 47)
            || arena.cpu.as_ptr().align_offset(8) != 0
        {
            return Err(Error::Gsp("invalid native compute DMA arena"));
        }
        let (command, rest) = arena.cpu.split_at_mut(COMMAND_BYTES);
        let (scratch, tail) = rest.split_at_mut(scratch_bytes);
        command.fill(0);
        scratch.fill(0);
        let scratch = ScratchPages::new(
            Dma::new(scratch, arena.bus + COMMAND_BYTES as u64),
            SCRATCH_VA,
            tpc_count,
        )?;
        Ok((
            Self {
                command: Dma::new(command, arena.bus),
                scratch,
            },
            Dma::new(tail, arena.bus + required as u64),
        ))
    }

    /// Exclusive CPU map of the shader's input word until staging consumes the buffer.
    pub fn map_input(&mut self) -> &mut [u8; 4] {
        let offset = crate::compute_owned::MESA_INPUT_OFFSET;
        (&mut self.command.cpu[offset..offset + 4])
            .try_into()
            .unwrap()
    }

    pub fn stage(mut self, classes: &[u32], token: u32) -> Result<StagedAddOne<'a>, Error> {
        let input = u32::from_le_bytes(*self.map_input());
        let mut command = ComputePages::new(self.command, COMMAND_VA)?;
        let plan = command.stage_add_one(classes, input, token, &self.scratch)?;
        Ok(StagedAddOne {
            command: command.into_dma()?,
            scratch: self.scratch,
            plan,
        })
    }
}

pub struct StagedAddOne<'a> {
    pub command: Dma<'a>,
    pub scratch: ScratchPages<'a>,
    pub plan: PreparedPlan,
}
