// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The GSP-RM boot, one step at a time, so the service can log each step and
//! a boot photo of the screen is enough to see where real hardware stopped.

use crate::falcon::{GSP, SEC2};
use crate::fw;
use crate::layout::{self, FbLayout, SysmemRefs};
use crate::msgq::{self, Queues};
use crate::regs;
use crate::rpc::{self, SystemInfo};
use crate::vbios::{FwsecCommand, Vbios};
use crate::{chip::Chip, libos, radix3, sequencer, Clock, Dma, Error, Mmio};

/// Firmware files (linux-firmware `nvidia/ga102/gsp/*-535.113.01.bin`).
pub struct Firmware<'a> {
    pub booter_load: &'a [u8],
    pub booter_unload: Option<&'a [u8]>,
    pub bootloader: &'a [u8],
    pub gsp: &'a [u8],
}

pub const FW_VERSION: &str = "535.113.01";

/// GPU-visible buffers the boot fills. Sizes come from [`Sizes::for_firmware`].
pub struct Memory<'a> {
    /// FWSEC, staged and patched (falcon DMA source).
    pub fwsec: Dma<'a>,
    /// Booter, staged and patched.
    pub booter: Dma<'a>,
    /// GSP-RM's `.fwimage`, copied page by page; Booter reads it through radix3.
    pub rm_image: Dma<'a>,
    pub radix3_l0: Dma<'a>,
    pub radix3_l1: Dma<'a>,
    pub radix3_l2: Dma<'a>,
    pub signature: Dma<'a>,
    pub bootloader: Dma<'a>,
    pub wpr_meta: Dma<'a>,
    pub libos: Dma<'a>,
    pub loginit: Dma<'a>,
    pub logintr: Dma<'a>,
    pub logrm: Dma<'a>,
    pub rmargs: Dma<'a>,
    pub shm: Dma<'a>,
    /// CPU-only scratch for assembling RPCs and receiving messages (>= 64 KiB).
    pub scratch: &'a mut [u8],
}

impl<'a> Memory<'a> {
    /// Cut every buffer out of one GPU-visible pool (a service's DMA pool), page by
    /// page, in the order the fields are listed. `bus` is the pool's first bus address.
    pub fn carve(pool: &'a mut [u8], bus: u64, sizes: &Sizes, scratch: &'a mut [u8]) -> Result<Memory<'a>, Error> {
        Self::carve_with_tail(pool, bus, sizes, scratch).map(|(memory, _)| memory)
    }

    /// Keep a disjoint DMA range for the post-boot driver while RM continues
    /// to use the boot buffers.
    pub fn carve_with_tail(
        pool: &'a mut [u8], bus: u64, sizes: &Sizes, scratch: &'a mut [u8],
    ) -> Result<(Memory<'a>, Dma<'a>), Error> {
        if bus % 4096 != 0 { return Err(Error::BadFirmware("DMA pool is not page aligned")); }
        if bus.checked_add(pool.len() as u64).is_none() {
            return Err(Error::BadFirmware("DMA pool bus range overflows"));
        }
        if pool.len() < sizes.total() { return Err(Error::BufferTooSmall { need: sizes.total(), have: pool.len() }); }
        if scratch.len() < 2 * msgq::MAX_MSG { return Err(Error::BufferTooSmall { need: 2 * msgq::MAX_MSG, have: scratch.len() }); }
        let mut rest = pool;
        let mut at = bus;
        let mut take = |n: usize| -> Dma<'a> {
            let n = page(n);
            let (a, b) = core::mem::take(&mut rest).split_at_mut(n);
            rest = b;
            let d = Dma::new(a, at);
            at += n as u64;
            d
        };
        let memory = Memory {
            fwsec: take(sizes.fwsec_max), booter: take(sizes.booter), rm_image: take(sizes.rm_image),
            radix3_l0: take(4096), radix3_l1: take(4096), radix3_l2: take(sizes.radix3_l2),
            signature: take(sizes.signature), bootloader: take(sizes.bootloader), wpr_meta: take(4096),
            libos: take(4096), loginit: take(libos::LOG_BUFFER_SIZE), logintr: take(libos::LOG_BUFFER_SIZE),
            logrm: take(libos::LOG_BUFFER_SIZE), rmargs: take(libos::RMARGS_SIZE), shm: take(sizes.shm), scratch,
        };
        Ok((memory, Dma::new(rest, at)))
    }
}

/// How big each buffer in [`Memory`] must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sizes {
    pub booter: usize,
    pub rm_image: usize,
    pub radix3_l2: usize,
    pub signature: usize,
    pub bootloader: usize,
    pub shm: usize,
    /// FWSEC comes from the VBIOS; 256 KiB covers every Ampere/Ada FWSEC seen.
    pub fwsec_max: usize,
}

impl Sizes {
    pub fn for_firmware(chip: &Chip, f: &Firmware) -> Result<Sizes, Error> {
        let booter = fw::booter(f.booter_load)?;
        let booter_len = match f.booter_unload {
            Some(u) => booter.staged_len().max(fw::booter(u)?.staged_len()),
            None => booter.staged_len(),
        };
        let (_, bl) = fw::bootloader(f.bootloader)?;
        let rm = fw::gsp_rm(f.gsp, chip.signature_section())?;
        Ok(Sizes {
            booter: page(booter_len),
            rm_image: page(rm.image.len()),
            radix3_l2: radix3::lvl2_len(rm.image.len()),
            signature: page(rm.signature.len()),
            bootloader: page(bl.len()),
            shm: msgq::shared_layout().total,
            fwsec_max: 256 * 1024,
        })
    }
    /// Total GPU-visible bytes, including the fixed small buffers.
    pub fn total(&self) -> usize {
        self.fwsec_max + self.booter + self.rm_image + 2 * 4096 + self.radix3_l2 + self.signature + self.bootloader
            + 4096 /* meta */ + 4096 /* libos */ + 3 * libos::LOG_BUFFER_SIZE + libos::RMARGS_SIZE + self.shm
    }
}

fn page(n: usize) -> usize { n.div_ceil(4096) * 4096 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step { Chip, Vbios, Layout, Prepare, Fwsec, Riscv, Booter, InitDone }

impl Step {
    pub fn name(self) -> &'static str {
        match self { Step::Chip => "chip", Step::Vbios => "vbios", Step::Layout => "layout", Step::Prepare => "prepare", Step::Fwsec => "fwsec_frts", Step::Riscv => "riscv", Step::Booter => "booter", Step::InitDone => "init_done" }
    }
}

/// Clock phases entered before the corresponding boot work starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Wait { Prelude, Sec2Unload, Prepare, FwsecFrts, GspRiscv, Sec2Load, GspInit, CpuSequencer, BeforeInitRpcs }

impl Wait {
    pub const COUNT: usize = Self::BeforeInitRpcs as usize + 1;

    pub fn name(self) -> &'static str {
        match self {
            Self::Prelude => "prelude", Self::Sec2Unload => "sec2_unload",
            Self::Prepare => "prepare", Self::FwsecFrts => "fwsec_frts",
            Self::GspRiscv => "gsp_riscv", Self::Sec2Load => "sec2_load",
            Self::GspInit => "gsp_init", Self::CpuSequencer => "cpu_sequencer",
            Self::BeforeInitRpcs => "before_init_rpcs",
        }
    }
}

/// What the boot learned, for the log and for later stages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub boot0: u32,
    pub chipset: u16,
    pub fb_size: u64,
    pub vbios_version: [u8; 5],
    pub vbios_len: usize,
    pub layout: FbLayout,
    /// Unnormalized PDISP workspace register sampled before firmware init.
    pub vga_workspace_raw: Option<u32>,
    pub fwsec_sig: u32,
    pub booter_sig: u32,
    pub wpr2_lo: u32,
    pub wpr2_hi: u32,
    pub app_version: u32,
    pub events: u32,
    pub sequencer_runs: u32,
    pub init_done: bool,
    /// RC or queued MMU fault observed before the first session could poll.
    pub boot_fault_seen: bool,
    /// True if a stale WPR2 (warm boot) was torn down via `booter_unload`.
    pub unloaded_wpr2: bool,
    /// Commands queued so far: the next command's sequence number (for [`crate::rm::Session`]).
    pub cmdq_seq: u32,
}

/// A step failed: which, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failed { pub step: Step, pub error: Error }

/// Boot settings that are not in the firmware.
pub struct Config {
    pub system: SystemInfo,
    /// Polls of the message queue while waiting for `GSP_INIT_DONE` (10 us each).
    pub init_polls: u32,
    /// Diagnostic only. Start GSP with a valid but empty command queue for 32 ms.
    pub observe_before_init_rpcs: bool,
}

/// Boot milestones and optional observations around firmware-requested work.
pub trait Log {
    fn step(&mut self, step: Step, r: &Report);
    /// Observe an existing receive poll without changing the firmware sequence.
    /// Event checkpoints are taken before processing the received event.
    fn init_checkpoint(&mut self, _mem: &Memory<'_>, _event: Option<msgq::Rpc>) {}
    /// The result is absent before execution. Afterward it includes the number
    /// of operations executed or the error that stopped the sequencer.
    fn sequencer(&mut self, _msg: &msgq::Rpc, _result: Option<&Result<u32, Error>>) {}
}
impl<F: FnMut(Step, &Report)> Log for F { fn step(&mut self, step: Step, r: &Report) { self(step, r) } }

/// Non-suspend / non-GC6 booter unload mailbox value in NVIDIA OpenRM 535.113.01
/// (`kernel_gsp_booter_tu102.c:138`) and Linux v6.13 Nouveau (`r535.c:2337`).
const UNLOAD_NO_SR_MAILBOX: u32 = 0xff;

/// Verify BAR0 still reports the expected live chip, WPR2 is down, and GSP RISC-V is inactive.
fn verify_wpr2_cleared(m: &mut impl Mmio, expected_boot0: u32) -> Result<(), Error> {
    let boot0 = m.read(regs::PMC_BOOT_0);
    if boot0 != expected_boot0 {
        return Err(Error::Gsp("PMC_BOOT_0 mismatch during WPR2 unload postflight"));
    }
    let wpr2_hi = m.read(regs::PFB_WPR2_ADDR_HI);
    if wpr2_hi != 0 {
        return Err(Error::Wpr2Busy(wpr2_hi));
    }
    if GSP.riscv_active(m) {
        return Err(Error::Gsp("GSP RISC-V still active after unload"));
    }
    Ok(())
}

/// Run the signed SEC2 unload booter and verify that WPR2 is down on the same live chip.
fn unload_wpr2(m: &mut impl Mmio, c: &mut impl Clock, ucode_bytes: &[u8], buf: &mut Dma,
               mailbox: u32, expected_boot0: u32) -> Result<(), Error> {
    let unload = fw::booter(ucode_bytes)?;
    let fuse = unload.fuse_register().ok_or(Error::NoSignature("booter_unload: unknown engine"))?;
    let idx = unload.signature_index(m.read(fuse))?;
    let need = unload.staged_len();
    if buf.len() < need { return Err(Error::BufferTooSmall { need, have: buf.len() }); }
    unload.stage(buf.cpu, idx)?;
    SEC2.run_hs(m, c, buf.bus, &unload, mailbox, Some(mailbox))?;
    verify_wpr2_cleared(m, expected_boot0)
}

fn run_fwsec(m: &mut impl Mmio, c: &mut impl Clock, fwsec: &crate::vbios::Fwsec,
             dma: &mut Dma, command: FwsecCommand) -> Result<(u32, u32, u32), Error> {
    let fuse = fwsec.ucode.fuse_register().ok_or(Error::NoSignature("fwsec: unknown engine"))?;
    let idx = fwsec.ucode.signature_index(m.read(fuse))?;
    let need = fwsec.ucode.staged_len();
    if dma.len() < need { return Err(Error::BufferTooSmall { need, have: dma.len() }); }
    fwsec.ucode.stage(dma.cpu, idx)?;
    fwsec.patch_command(dma.cpu, command)?;
    let (a, b) = GSP.run_hs(m, c, dma.bus, &fwsec.ucode, 0, None)?;
    Ok((idx, a, b))
}

/// Native, non-GC6 GA10x exit after the processor has acknowledged suspension.
pub(crate) fn finish_driver_exit(m: &mut impl Mmio, c: &mut impl Clock, mem: &mut Memory,
                                 vbios: &Vbios, unload: &[u8]) -> Result<(), Error> {
    let expected_boot0 = m.read(regs::PMC_BOOT_0);
    if !Chip::decode(expected_boot0).is_some_and(|chip| chip.gsp_boot_supported()) {
        return Err(Error::UnsupportedChip(expected_boot0));
    }
    // run_hs resets the GSP Falcon before loading the SB image into IMEM/DMEM.
    let (_, _, mailbox1) = run_fwsec(m, c, &vbios.fwsec()?, &mut mem.fwsec, FwsecCommand::Sb)?;
    let err = m.read(regs::SB_ERR_SCRATCH) & 0xffff;
    if err != 0 { return Err(Error::FalconFailed { falcon: "fwsec-sb", mbox0: err, mbox1: mailbox1 }); }
    match m.read(regs::PFB_WPR2_ADDR_HI) {
        0 => verify_wpr2_cleared(m, expected_boot0),
        u32::MAX => Err(Error::Wpr2Busy(u32::MAX)),
        _ => unload_wpr2(m, c, unload, &mut mem.booter, UNLOAD_NO_SR_MAILBOX, expected_boot0),
    }
}

/// Run the whole boot. `vbios` receives the ROM (1 MiB is always enough).
pub fn boot(m: &mut impl Mmio, c: &mut impl Clock, cfg: &Config, f: &Firmware, vbios: &mut [u8], mem: &mut Memory, log: &mut impl Log) -> Result<Report, Failed> {
    let mut r = Report::default();
    let fail = |step| move |error| Failed { step, error };

    // 1. Chip and memory.
    c.boot_wait(Wait::Prelude);
    let boot0 = m.read(regs::PMC_BOOT_0);
    let chip = Chip::decode(boot0).ok_or(Failed { step: Step::Chip, error: Error::UnsupportedChip(boot0) })?;
    if !chip.gsp_boot_supported() { return Err(Failed { step: Step::Chip, error: Error::UnsupportedChip(boot0) }); }
    r.boot0 = boot0;
    r.chipset = chip.chipset;
    let fb_mib = m.read(regs::PFB_VIDMEM_SIZE_MB);
    // A function reset can leave BAR0 partly readable while FB control
    // registers return a poison value (observed 0xbadf5108 on x17 v140).
    // Reject it before computing VRAM addresses or running FWSEC-FRTS.
    if !(1024..=131_072).contains(&fb_mib) {
        return Err(Failed { step: Step::Chip, error: Error::Gsp("invalid framebuffer size register") });
    }
    r.fb_size = (u64::from(fb_mib)) << 20;
    let wpr2_hi = m.read(regs::PFB_WPR2_ADDR_HI);
    if wpr2_hi != 0 {
        match f.booter_unload {
            Some(u) => {
                c.boot_wait(Wait::Sec2Unload);
                unload_wpr2(m, c, u, &mut mem.booter, UNLOAD_NO_SR_MAILBOX, boot0).map_err(fail(Step::Chip))?;
                r.unloaded_wpr2 = true;
                c.boot_wait(Wait::Prelude);
            }
            None => return Err(Failed { step: Step::Chip, error: Error::Wpr2Busy(wpr2_hi) }),
        }
    }
    log.step(Step::Chip, &r);

    // 2. VBIOS and FWSEC.
    let n = crate::vbios::read_prom(m, vbios).map_err(fail(Step::Vbios))?;
    r.vbios_len = n;
    let vb = Vbios::parse(&vbios[..n]).map_err(fail(Step::Vbios))?;
    r.vbios_version = vb.version().unwrap_or_default();
    let fwsec = vb.fwsec().map_err(fail(Step::Vbios))?;
    log.step(Step::Vbios, &r);

    // 3. Firmware files and the VRAM layout.
    let booter = fw::booter(f.booter_load).map_err(fail(Step::Layout))?;
    let (bl_desc, bl) = fw::bootloader(f.bootloader).map_err(fail(Step::Layout))?;
    let rm = fw::gsp_rm(f.gsp, chip.signature_section()).map_err(fail(Step::Layout))?;
    r.app_version = bl_desc.app_version;
    r.vga_workspace_raw = Some(m.read(regs::PDISP_VGA_WORKSPACE_BASE));
    let l = FbLayout::compute(r.fb_size, r.vga_workspace_raw, bl.len() as u64, rm.image.len() as u64).map_err(fail(Step::Layout))?;
    r.layout = l;
    log.step(Step::Layout, &r);

    // 4. System memory: GSP-RM image + radix3, signature, bootloader, meta,
    //    LibOS arguments and logs, RM arguments, queues and first RPCs.
    c.boot_wait(Wait::Prepare);
    prepare(&l, &bl_desc, bl, &rm, mem).map_err(fail(Step::Prepare))?;
    if !cfg.observe_before_init_rpcs {
        queue_init_rpcs(m, cfg, mem, &mut r).map_err(fail(Step::Prepare))?;
    } else {
        // The empty queue has no publication fence from Queues::push.
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }
    log.step(Step::Prepare, &r);

    // 5. FWSEC-FRTS on the GSP falcon carves WPR2.
    c.boot_wait(Wait::FwsecFrts);
    let (idx, a, b) = run_fwsec(m, c, &fwsec, &mut mem.fwsec, FwsecCommand::Frts {
        addr: l.frts.addr, size: l.frts.size,
    }).map_err(fail(Step::Fwsec))?;
    r.fwsec_sig = idx;
    let err = m.read(regs::FRTS_ERR_SCRATCH) >> 16;
    if err != 0 { return Err(Failed { step: Step::Fwsec, error: Error::FalconFailed { falcon: "fwsec-frts", mbox0: err, mbox1: b.max(a) } }); }
    r.wpr2_lo = m.read(regs::PFB_WPR2_ADDR_LO);
    r.wpr2_hi = m.read(regs::PFB_WPR2_ADDR_HI);
    if r.wpr2_hi == 0 { return Err(Failed { step: Step::Fwsec, error: Error::Gsp("fwsec-frts ran but WPR2 is not set") }); }
    log.step(Step::Fwsec, &r);

    // 6. GSP into RISC-V mode, pointed at the LibOS arguments.
    c.boot_wait(Wait::GspRiscv);
    GSP.reset_riscv(m, c).map_err(fail(Step::Riscv))?;
    GSP.wr(m, regs::falcon::MAILBOX0, mem.libos.bus as u32);
    GSP.wr(m, regs::falcon::MAILBOX1, (mem.libos.bus >> 32) as u32);
    log.step(Step::Riscv, &r);

    // 7. Booter on SEC2 loads GSP-RM into WPR2 and starts it.
    c.boot_wait(Wait::Sec2Load);
    let fuse = booter.fuse_register().ok_or(Failed { step: Step::Booter, error: Error::NoSignature("booter: unknown engine") })?;
    let idx = booter.signature_index(m.read(fuse)).map_err(fail(Step::Booter))?;
    r.booter_sig = idx;
    booter.stage(mem.booter.cpu, idx).map_err(fail(Step::Booter))?;
    let meta = mem.wpr_meta.bus;
    SEC2.run_hs(m, c, mem.booter.bus, &booter, meta as u32, Some((meta >> 32) as u32)).map_err(fail(Step::Booter))?;
    GSP.wr(m, regs::falcon::OS, bl_desc.app_version);
    if !GSP.riscv_active(m) { return Err(Failed { step: Step::Booter, error: Error::Gsp("GSP RISC-V core not running after Booter") }); }
    log.step(Step::Booter, &r);

    if cfg.observe_before_init_rpcs {
        c.boot_wait(Wait::BeforeInitRpcs);
        log.init_checkpoint(mem, None);
        c.delay_us(32_000);
        log.init_checkpoint(mem, None);
        queue_init_rpcs(m, cfg, mem, &mut r).map_err(fail(Step::InitDone))?;
    }

    // 8. Wait for GSP_INIT_DONE, serving the CPU sequencer meanwhile.
    c.boot_wait(Wait::GspInit);
    wait_init_done(m, c, cfg, mem, &mut r, bl_desc.app_version, log).map_err(fail(Step::InitDone))?;
    log.step(Step::InitDone, &r);
    Ok(r)
}

fn prepare(l: &FbLayout, bl_desc: &fw::RiscvDesc, bl: &[u8], rm: &fw::GspRm, mem: &mut Memory) -> Result<(), Error> {
    let fit = |d: &Dma, n: usize| if d.len() < n { Err(Error::BufferTooSmall { need: n, have: d.len() }) } else { Ok(()) };
    fit(&mem.rm_image, rm.image.len())?;
    mem.rm_image.cpu[..rm.image.len()].copy_from_slice(rm.image);
    let base = mem.rm_image.bus;
    radix3::build(&mut mem.radix3_l0, &mut mem.radix3_l1, &mut mem.radix3_l2, rm.image.len(), |i| base + (i * radix3::PAGE) as u64)?;
    fit(&mem.signature, rm.signature.len())?;
    mem.signature.cpu.fill(0);
    mem.signature.cpu[..rm.signature.len()].copy_from_slice(rm.signature);
    fit(&mem.bootloader, bl.len())?;
    mem.bootloader.cpu[..bl.len()].copy_from_slice(bl);
    fit(&mem.wpr_meta, layout::WPR_META_SIZE)?;
    let refs = SysmemRefs {
        radix3_elf: mem.radix3_l0.bus,
        bootloader: mem.bootloader.bus,
        bootloader_size: bl.len() as u64,
        bootloader_code_offset: bl_desc.monitor_code_offset as u64,
        bootloader_data_offset: bl_desc.monitor_data_offset as u64,
        bootloader_manifest_offset: bl_desc.manifest_offset as u64,
        signature: mem.signature.bus,
        signature_size: rm.signature.len() as u64,
    };
    layout::write_wpr_meta(mem.wpr_meta.cpu, l, &refs);

    // LibOS: three log buffers and the RM arguments.
    for d in [&mut mem.loginit, &mut mem.logintr, &mut mem.logrm] { fit(d, libos::LOG_BUFFER_SIZE)?; libos::init_log_buffer(d); }
    fit(&mem.libos, 4 * libos::ARG_SIZE)?;
    mem.libos.cpu.fill(0);
    libos::write_region(mem.libos.cpu, 0, "LOGINIT", mem.loginit.bus, mem.loginit.len() as u64);
    libos::write_region(mem.libos.cpu, 1, "LOGINTR", mem.logintr.bus, mem.logintr.len() as u64);
    libos::write_region(mem.libos.cpu, 2, "LOGRM", mem.logrm.bus, mem.logrm.len() as u64);
    let sl = msgq::init_shared(&mut mem.shm)?;
    fit(&mem.rmargs, libos::RMARGS_SIZE)?;
    libos::write_rmargs(mem.rmargs.cpu, mem.shm.bus, sl.pte_count, sl.cmdq_off as u64, sl.msgq_off as u64);
    libos::write_region(mem.libos.cpu, 3, "RMARGS", mem.rmargs.bus, mem.rmargs.len() as u64);
    Ok(())
}

fn queue_init_rpcs(m: &mut impl Mmio, cfg: &Config, mem: &mut Memory, r: &mut Report) -> Result<(), Error> {
    let mut q = Queues::new(msgq::shared_layout());
    let (scratch, payload) = mem.scratch.split_at_mut(msgq::MAX_MSG.min(mem.scratch.len() / 2));
    let mut info = [0u8; rpc::SYSTEM_INFO_SIZE];
    rpc::system_info(&mut info, &cfg.system);
    q.push(mem.shm.cpu, scratch, rpc::FN_GSP_SET_SYSTEM_INFO, &info)?;
    let n = rpc::registry(payload, rpc::DEFAULT_REGISTRY)?;
    q.push(mem.shm.cpu, scratch, rpc::FN_SET_REGISTRY, &payload[..n])?;
    r.cmdq_seq = q.seq;
    GSP.wr(m, regs::falcon::QUEUE_HEAD0, 0);
    Ok(())
}

fn wait_init_done(m: &mut impl Mmio, c: &mut impl Clock, cfg: &Config, mem: &mut Memory,
                  r: &mut Report, app_version: u32, log: &mut impl Log) -> Result<(), Error> {
    let mut q = Queues::new(msgq::shared_layout());
    let resume = sequencer::Resume { libos_bus: mem.libos.bus, app_version };
    let mut saved = [0u32; 8];
    for poll in 0..cfg.init_polls.max(1) {
        if poll % 128 == 0 {
            log.init_checkpoint(mem, None);
        }
        match q.recv(mem.shm.cpu, mem.scratch)? {
            Some(msg) => {
                log.init_checkpoint(mem, Some(msg));
                r.events += 1;
                if msg.result != 0 {
                    return Err(Error::Rpc { function: msg.function, status: msg.result });
                }
                match msg.function {
                    rpc::EV_RC_TRIGGERED | rpc::EV_MMU_FAULT_QUEUED => r.boot_fault_seen = true,
                    rpc::EV_GSP_INIT_DONE => { r.init_done = true; return Ok(()); }
                    rpc::EV_GSP_RUN_CPU_SEQUENCER => {
                        c.boot_wait(Wait::CpuSequencer);
                        log.sequencer(&msg, None);
                        let result = sequencer::run(m, c, &mem.scratch[..msg.len], &resume, &mut saved);
                        log.sequencer(&msg, Some(&result));
                        result?;
                        c.boot_wait(Wait::GspInit);
                        r.sequencer_runs += 1;
                    }
                    _ => {} // logs, user shared data, perf updates: not needed yet
                }
            }
            None => c.delay_us(10),
        }
    }
    Err(Error::Gsp("timed out waiting for GSP_INIT_DONE"))
}
