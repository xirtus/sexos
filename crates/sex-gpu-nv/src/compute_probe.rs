// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Host-side GA104 compute admission and packet draft.
//!
//! R535's class-list control and the x17 v6 trace establish that C7C0 can be
//! allocated. They do not prove a GR channel, QMD execution or output bytes.
//! This module only validates caller-owned ranges and encodes the QMD/method
//! stream. The owner must keep all backing pinned through a verified fence or
//! an independently confirmed GPU reset before publishing a GPFIFO entry.
//!
//! TODO(x17): Join the raw bytes emitted by the Linux producer to the same EXEC
//! and its GPFIFO readback before treating this draft as a hardware oracle.

use core::ops::Range;
use sex_satin::{
    push::{self, ComputeSetup, Push},
    qmd::{self, Launch, Qmd},
};

pub const CHANNEL_CLASS: u32 = push::AMPERE_CHANNEL_GPFIFO_A;
pub const COMPUTE_CLASS: u32 = push::AMPERE_COMPUTE_B;
pub const PACKET_WORDS: usize = 64;
const GPU_VA_LIMIT: u64 = 1 << 40;
const SCRATCH_TPC_ALIGN: u64 = 0x8000;
const NON_THROTTLED_MAX_SM_COUNT: u32 = 0xff;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    MissingChannelClass,
    MissingComputeClass,
    InvalidRange(&'static str),
    Overlap,
    InvalidLaunch,
    Qmd(qmd::Error),
    Push(push::Error),
}

/// GPU VAs that a future exclusive GR channel must map. The program, root,
/// QMD, scratch, output, push buffer and fence cannot alias one another. CPU owners
/// of these ranges are intentionally outside this pure encoder.
#[derive(Clone, Debug)]
pub struct Windows {
    pub program: Range<u64>,
    pub root: Range<u64>,
    pub qmd: Range<u64>,
    pub scratch: Range<u64>,
    pub output: Range<u64>,
    pub push: Range<u64>,
    pub fence: Range<u64>,
}

#[derive(Clone, Copy, Debug)]
pub struct Grid {
    pub registers: u32,
    pub local_size: [u32; 3],
    pub groups: [u32; 3],
    pub shared_bytes: u32,
    pub barriers: u32,
    pub root_bytes: u32,
    /// Shader local-memory stride, in bytes per TPC.
    pub scratch_per_tpc: u64,
    /// Number of TPCs whose local memory the supplied scratch window covers.
    pub tpc_count: u32,
    /// A private, initially zero completion word receives this exact value.
    pub fence_token: u32,
}

/// Prepublication bytes. `gp_fifo_entry` is only an encoding; no ring/USERD
/// write, doorbell, or lifetime retirement happens in this module.
pub struct Draft {
    qmd: Qmd,
    packet: [u32; PACKET_WORDS],
    words: usize,
    gp_fifo_entry: u64,
    fence_token: u32,
    program_va: u64,
    root_va: u64,
    qmd_va: u64,
    push_va: u64,
    scratch: Range<u64>,
}

impl Draft {
    pub fn qmd(&self) -> &Qmd {
        &self.qmd
    }
    pub fn packet(&self) -> &[u32] {
        &self.packet[..self.words]
    }
    pub fn gp_fifo_entry(&self) -> u64 {
        self.gp_fifo_entry
    }
    pub fn fence_token(&self) -> u32 {
        self.fence_token
    }
    pub fn program_va(&self) -> u64 {
        self.program_va
    }
    pub fn root_va(&self) -> u64 {
        self.root_va
    }
    pub fn qmd_va(&self) -> u64 {
        self.qmd_va
    }
    pub fn push_va(&self) -> u64 {
        self.push_va
    }
    pub fn scratch(&self) -> &Range<u64> {
        &self.scratch
    }
}

/// The distinct C7C0 no-dispatch control. The class bind and scheduler
/// invalidate follow NVK 25.0.3. The tail is the C7C0 semaphore release
/// from NVIDIA 535.113.01, with a one-word flushed write.
pub(crate) fn control_packet(fence: u64, token: u32) -> Result<[u32; 8], Error> {
    if fence == 0 || fence % 4 != 0 || fence >= GPU_VA_LIMIT || token == 0 {
        return Err(Error::InvalidRange("control fence"));
    }
    let mut words = [0; 8];
    let mut push = Push::new(&mut words);
    push.inc(
        push::SUBC_COMPUTE,
        push::method::SET_OBJECT,
        &[COMPUTE_CLASS],
    )
    .map_err(Error::Push)?;
    push.immd(push::SUBC_COMPUTE, push::method::INVALIDATE_SKED_CACHES, 0)
        .map_err(Error::Push)?;
    push::release_semaphore(&mut push, fence, token).map_err(Error::Push)?;
    Ok(words)
}

fn bounded(name: &'static str, range: &Range<u64>, align: u64, minimum: u64) -> Result<(), Error> {
    if range.start == 0
        || range.start % align != 0
        || range.end <= range.start
        || range.end > GPU_VA_LIMIT
        || range.end - range.start < minimum
    {
        return Err(Error::InvalidRange(name));
    }
    Ok(())
}

fn disjoint(w: &Windows) -> bool {
    let all = [
        &w.program, &w.root, &w.qmd, &w.scratch, &w.output, &w.push, &w.fence,
    ];
    for (i, a) in all.iter().enumerate() {
        if all
            .iter()
            .skip(i + 1)
            .any(|b| a.start < b.end && b.start < a.end)
        {
            return false;
        }
    }
    true
}

/// Draft one C7C0 launch only after the live R535 device class list contains
/// both classes. A GR engine route and RM object allocation are still separate
/// hardware admissions; callers must not interpret this as a runnable channel.
pub fn draft(classes: &[u32], w: &Windows, g: Grid) -> Result<Draft, Error> {
    draft_with_cbuf1(classes, w, g, None, true)
}

/// Draft the pinned Mesa/NVK shader shape.  Unlike [`draft`], completion is
/// not encoded in the QMD: the checked-in Mesa oracle has semaphore release
/// disabled, and CBUF 1 names the independently owned descriptor table.
pub fn draft_mesa_fixture(
    classes: &[u32],
    w: &Windows,
    g: Grid,
    set0: Range<u64>,
) -> Result<Draft, Error> {
    bounded("set0", &set0, 16, 16)?;
    if set0.start < w.root.start || set0.end > w.root.end {
        return Err(Error::InvalidRange("set0"));
    }
    // nvk_cmd_upload_qmd aligns the 16-byte set payload to the device's
    // 64-byte minimum CBUF alignment (also the committed set0 blob size).
    draft_with_cbuf1(classes, w, g, Some((set0.start, 64)), false)
}

fn draft_with_cbuf1(
    classes: &[u32],
    w: &Windows,
    g: Grid,
    cbuf1: Option<(u64, u32)>,
    release: bool,
) -> Result<Draft, Error> {
    if !classes.contains(&CHANNEL_CLASS) {
        return Err(Error::MissingChannelClass);
    }
    if !classes.contains(&COMPUTE_CLASS) {
        return Err(Error::MissingComputeClass);
    }
    bounded("program", &w.program, 256, 256)?;
    bounded("root", &w.root, 256, 16)?;
    bounded("qmd", &w.qmd, 256, qmd::QMD_BYTES as u64)?;
    bounded("scratch", &w.scratch, 4096, 4096)?;
    bounded("output", &w.output, 4096, 4096)?;
    bounded("push", &w.push, 4, (PACKET_WORDS * 4) as u64)?;
    bounded("fence", &w.fence, 4, 4)?;
    if !disjoint(w) {
        return Err(Error::Overlap);
    }
    let threads = g
        .local_size
        .iter()
        .try_fold(1u64, |n, &d| n.checked_mul(u64::from(d)));
    // NVK 25.0.3 nvk_slm_area_ensure rounds each TPC stride to 32 KiB
    // before allocating the extent for all TPCs.
    let scratch_needed = g.scratch_per_tpc.checked_mul(u64::from(g.tpc_count));
    if g.fence_token == 0
        || g.registers == 0
        || g.registers > 511
        || g.local_size.contains(&0)
        || g.groups.contains(&0)
        || !matches!(threads, Some(1..=1024))
        || g.tpc_count == 0
        || g.scratch_per_tpc == 0
        || g.scratch_per_tpc % SCRATCH_TPC_ALIGN != 0
        || scratch_needed.is_none_or(|n| n > w.scratch.end - w.scratch.start)
        || g.barriers > 31
        || g.root_bytes == 0
        || g.root_bytes > 131_056
        || ((u64::from(g.root_bytes) + 15) & !15) > w.root.end - w.root.start
    {
        return Err(Error::InvalidLaunch);
    }
    let mut qmd = qmd::build(&Launch {
        program: w.program.start,
        regs: g.registers,
        local_size: g.local_size,
        groups: g.groups,
        shared_bytes: g.shared_bytes,
        barriers: g.barriers,
        root: w.root.start,
        root_bytes: g.root_bytes,
        release: release.then_some((w.fence.start, g.fence_token)),
    })
    .map_err(Error::Qmd)?;
    if let Some((address, bytes)) = cbuf1 {
        qmd.set(qmd::cb_valid(1), 1).map_err(Error::Qmd)?;
        qmd.set(qmd::cb_addr_lower(1), address & 0xffff_ffff)
            .map_err(Error::Qmd)?;
        qmd.set(qmd::cb_addr_upper(1), address >> 32)
            .map_err(Error::Qmd)?;
        qmd.set(qmd::cb_size_shifted4(1), u64::from(bytes.div_ceil(16)))
            .map_err(Error::Qmd)?;
    }
    let mut packet = [0u32; PACKET_WORDS];
    let mut push = Push::new(&mut packet);
    push::compute_setup(
        &mut push,
        &ComputeSetup {
            local_memory: w.scratch.start,
            local_memory_bytes: w.scratch.end - w.scratch.start,
            local_per_tpc: g.scratch_per_tpc,
            // NVK's emitted MAX_SM_COUNT value is independent of TPC count.
            max_sm_count: NON_THROTTLED_MAX_SM_COUNT,
        },
    )
    .map_err(Error::Push)?;
    // Mesa NVK 25.0.3, nvk_cmd_buffer_begin_compute: invalidate scheduler
    // caches at primary command-buffer start. C7C0 inherits the same method.
    // The shader-cache invalidate in dispatch is a separate operation.
    push.immd(push::SUBC_COMPUTE, push::method::INVALIDATE_SKED_CACHES, 0)
        .map_err(Error::Push)?;
    push::dispatch(&mut push, w.qmd.start).map_err(Error::Push)?;
    let words = push.len();
    let gp_fifo_entry =
        push::try_gp_entry(w.push.start, words as u32).ok_or(Error::InvalidRange("push entry"))?;
    Ok(Draft {
        qmd,
        packet,
        words,
        gp_fifo_entry,
        fence_token: g.fence_token,
        program_va: w.program.start,
        root_va: w.root.start,
        qmd_va: w.qmd.start,
        push_va: w.push.start,
        scratch: w.scratch.clone(),
    })
}
