// SPDX-License-Identifier: GPL-3.0-only
//! A Files-private KEEP page per ordinary program row. The tag versions the on-page
//! layout across image replacement. Only byte arrays and integers cross that boundary.
use core::sync::atomic::{AtomicU64, Ordering};

const VERSION: u64 = u64::from_le_bytes(*b"FSBIND01");

#[repr(C, align(4096))]
pub struct Page {
    tag: AtomicU64,
    target: u32,
    task: u32,
    root_len: u16,
    args_len: u16,
    picked_len: u16,
    system: u8,
    root: [u8; 64],
    args: [u8; 256],
    picked: [u8; 1024],
}

const _: () = assert!(core::mem::size_of::<Page>() == 4096);

pub struct Record<'a> {
    pub target: u32,
    pub task: u32,
    pub system: bool,
    pub root: &'a [u8],
    pub args: &'a [u8],
    pub picked: &'a [u8],
}

impl Page {
    pub const fn new() -> Self {
        Self { tag: AtomicU64::new(0), target: 0, task: 0, root_len: 0, args_len: 0,
            picked_len: 0, system: 0, root: [0; 64], args: [0; 256], picked: [0; 1024] }
    }

    pub fn clear(&mut self) {
        self.tag.store(0, Ordering::SeqCst);
        core::sync::atomic::compiler_fence(Ordering::SeqCst);
    }

    pub fn wipe(&mut self) {
        self.clear();
        for byte in self.root.iter_mut().chain(&mut self.args).chain(&mut self.picked) {
            unsafe { core::ptr::write_volatile(byte, 0); }
        }
    }

    pub fn write(&mut self, r: Record<'_>) {
        // A fault during replacement must never join one task's name to another's rights.
        self.clear();
        if r.root.len() > self.root.len() || r.args.len() > self.args.len()
            || r.picked.len() > self.picked.len() { return; }
        self.target = r.target;
        self.task = r.task;
        self.system = r.system as u8;
        self.root_len = r.root.len() as u16;
        self.args_len = r.args.len() as u16;
        self.picked_len = r.picked.len() as u16;
        self.root[..r.root.len()].copy_from_slice(r.root);
        self.args[..r.args.len()].copy_from_slice(r.args);
        self.picked[..r.picked.len()].copy_from_slice(r.picked);
        self.tag.store(VERSION, Ordering::Release);
    }

    pub fn read(&self, target: u32, live: impl FnOnce(u32, u32) -> bool) -> Option<Record<'_>> {
        if self.tag.load(Ordering::Acquire) != VERSION || self.target != target
            || self.task == 0 || self.system > 1 || !live(target, self.task) { return None; }
        Some(Record { target, task: self.task, system: self.system == 1,
            root: self.root.get(..self.root_len as usize)?,
            args: self.args.get(..self.args_len as usize)?,
            picked: self.picked.get(..self.picked_len as usize)? })
    }
}
