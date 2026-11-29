// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! `vkCmdDispatch`: one compiled kernel, its root table and its QMD, recorded into a
//! push buffer. The QMD and root table travel inline in the push buffer (the compute
//! class copies them to their slots before the launch reads them), so a dispatch needs
//! no CPU write into GPU memory.

use crate::push::{self, Push};
use crate::qmd::{self, Launch};
use crate::root::Root;
use sex_bobbin::Kernel;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Push(push::Error),
    Qmd(qmd::Error),
}

impl From<push::Error> for Error {
    fn from(e: push::Error) -> Self {
        Error::Push(e)
    }
}
impl From<qmd::Error> for Error {
    fn from(e: qmd::Error) -> Self {
        Error::Qmd(e)
    }
}

/// Where this dispatch's pieces live in GPU memory.
#[derive(Clone, Copy, Debug)]
pub struct Slots {
    /// The kernel's code, already uploaded (programs are uploaded once per pipeline).
    pub program: u64,
    /// 256-byte aligned, `ROOT_SIZE` bytes, private to this dispatch until it completes.
    pub root: u64,
    /// 256-byte aligned, 256 bytes, private to this dispatch until it completes.
    pub qmd: u64,
}

pub fn record(p: &mut Push, k: &Kernel, root: &mut Root, s: Slots, groups: [u32; 3], release: Option<(u64, u32)>) -> Result<qmd::Qmd, Error> {
    root.set_groups(groups);
    let q = qmd::build(&Launch {
        program: s.program,
        regs: k.regs,
        local_size: k.local_size,
        groups,
        shared_bytes: k.shared_bytes,
        barriers: k.barriers,
        root: s.root,
        root_bytes: sex_bobbin::abi::ROOT_SIZE,
        release,
    })?;
    push::upload_inline(p, s.root, &root.0)?;
    push::upload_inline(p, s.qmd, &q.0)?;
    push::dispatch(p, s.qmd)?;
    Ok(q)
}

/// Uploads a kernel's code (once per `VkPipeline`).
pub fn upload_program(p: &mut Push, at: u64, k: &Kernel) -> Result<(), Error> {
    let mut words = [0u32; 1024];
    for (n, chunk) in k.bytes.chunks(4096).enumerate() {
        let w = chunk.len() / 4;
        for (i, c) in chunk.chunks_exact(4).enumerate() {
            words[i] = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        }
        push::upload_inline(p, at + (n * 4096) as u64, &words[..w])?;
    }
    Ok(())
}
