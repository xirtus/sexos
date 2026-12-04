// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The Platform Security Processor (PSP, IP block MP0) as the GPU driver sees
//! it: the only way to get signed firmware into the GFX, SDMA, VCN, ... engines.
//!
//! Facts come from AMD's MIT-licensed `psp_gfx_if.h` (command ids, structures,
//! firmware types) and `mp_13_0_2_offset.h` (mailbox offsets; MP0 14.0.1 in
//! Strix Halo uses the same C2PMSG layout as MP0 13.0.x APUs).
//!
//! On an APU the platform firmware has already started the PSP's trusted OS
//! (sOS) before the OS boots, so the driver never touches the bootloader
//! mailbox (C2PMSG_35/36). It:
//! 1. checks sOS is alive ([`Psp::sos_alive`]),
//! 2. hands sOS a kernel-mode ring ([`Psp::ring_create`]),
//! 3. sends the TOC so sOS can say how big the trusted memory region must be
//!    ([`Psp::load_toc`]),
//! 4. gives it that region ([`Psp::setup_tmr`]),
//! 5. sends each engine firmware ([`Psp::load_ip_fw`]); sOS checks the
//!    signature, copies it into the TMR and starts or arms the engine.
//!
//! The ring is a 4 KiB circle of 64-byte frames; each frame points at a 1 KiB
//! command buffer and at a fence that sOS writes with the frame's fence value
//! when it has answered in the command buffer's response area.

use crate::{wait_reg, Error, GpuMem, Mmio, Segments};

/// Microsecond delays the handshake needs. A service backs it with its clock;
/// the host gate does nothing.
pub trait Delay {
    fn delay_us(&mut self, us: u32);
}

/// MP0 mailbox registers (`regMP0_SMN_C2PMSG_*`), dword offsets in segment 0.
pub mod reg {
    /// Bootloader command / status (bit 31 = ready). Unused on APUs.
    pub const C2PMSG_35: u32 = 0x0063;
    /// Bootloader argument: firmware address >> 20. Unused on APUs.
    pub const C2PMSG_36: u32 = 0x0064;
    /// Ring control: command in bits 23:16, response flag bit 31, status 15:0.
    pub const C2PMSG_64: u32 = 0x0080;
    /// Kernel-mode ring write pointer, in dwords.
    pub const C2PMSG_67: u32 = 0x0083;
    /// Ring address, low 32 bits.
    pub const C2PMSG_69: u32 = 0x0085;
    /// Ring address, high 32 bits.
    pub const C2PMSG_70: u32 = 0x0086;
    /// Ring size in bytes.
    pub const C2PMSG_71: u32 = 0x0087;
    /// Non-zero once the trusted OS (sOS) runs; its version.
    pub const C2PMSG_81: u32 = 0x0091;
}

/// Ring control commands written to C2PMSG_64 (`GFX_CTRL_CMD_ID_*`).
pub mod ctrl {
    pub const INIT_RBI_RING: u32 = 0x0001_0000;
    pub const INIT_GPCOM_RING: u32 = 0x0002_0000;
    pub const DESTROY_RINGS: u32 = 0x0003_0000;
    /// Ring type in bits 23:16: user mode (RBI) = 1, kernel mode (GPCOM) = 2.
    pub const RING_TYPE_KM: u32 = 2;
}

/// Response flag and the bits a ready/finished mailbox must show.
pub const RESP_FLAG: u32 = 0x8000_0000;
pub const RESP_MASK: u32 = 0x8000_FFFF;

/// Ring commands (`GFX_CMD_ID_*`).
pub mod cmd {
    pub const LOAD_TA: u32 = 0x01;
    pub const UNLOAD_TA: u32 = 0x02;
    pub const INVOKE_CMD: u32 = 0x03;
    pub const LOAD_ASD: u32 = 0x04;
    pub const SETUP_TMR: u32 = 0x05;
    pub const LOAD_IP_FW: u32 = 0x06;
    pub const DESTROY_TMR: u32 = 0x07;
    pub const LOAD_TOC: u32 = 0x20;
    pub const AUTOLOAD_RLC: u32 = 0x21;
    pub const BOOT_CFG: u32 = 0x22;
}

/// Firmware types for LOAD_IP_FW (`enum psp_gfx_fw_type`); the ones RDNA 3.5
/// APUs use.
pub mod fw {
    pub const CP_ME: u32 = 1;
    pub const CP_PFP: u32 = 2;
    pub const CP_MEC: u32 = 4;
    pub const CP_MEC_ME1: u32 = 5;
    pub const RLC_V: u32 = 7;
    pub const RLC_G: u32 = 8;
    pub const SDMA0: u32 = 9;
    pub const SMU: u32 = 18;
    pub const RLC_RESTORE_LIST_GPM_MEM: u32 = 20;
    pub const RLC_RESTORE_LIST_SRM_MEM: u32 = 21;
    pub const RLC_RESTORE_LIST_SRM_CNTL: u32 = 22;
    pub const TOC: u32 = 24;
    pub const RLC_P: u32 = 25;
    pub const RLC_IRAM: u32 = 26;
    pub const CP_MES: u32 = 33;
    pub const MES_STACK: u32 = 34;
    pub const RLC_DRAM_BOOT: u32 = 48;
    pub const VCN0_RAM: u32 = 49;
    pub const DMUB: u32 = 51;
    pub const VCN1: u32 = 58;
    pub const CAP: u32 = 62;
    pub const REG_LIST: u32 = 67;
    pub const IMU_I: u32 = 68;
    pub const IMU_D: u32 = 69;
    pub const LSDMA: u32 = 70;
    pub const SDMA_UCODE_TH0: u32 = 71;
    pub const SDMA_UCODE_TH1: u32 = 72;
    pub const RS64_MES: u32 = 76;
    pub const RS64_MES_STACK: u32 = 77;
    pub const RS64_KIQ: u32 = 78;
    pub const RS64_KIQ_STACK: u32 = 79;
    pub const CP_MES_KIQ: u32 = 81;
    pub const MES_KIQ_STACK: u32 = 82;
    pub const RS64_PFP: u32 = 87;
    pub const RS64_ME: u32 = 88;
    pub const RS64_MEC: u32 = 89;
    pub const RS64_PFP_P0_STACK: u32 = 90;
    pub const RS64_PFP_P1_STACK: u32 = 91;
    pub const RS64_ME_P0_STACK: u32 = 92;
    pub const RS64_ME_P1_STACK: u32 = 93;
    pub const RS64_MEC_P0_STACK: u32 = 94;
    pub const RS64_MEC_P1_STACK: u32 = 95;
    pub const RS64_MEC_P2_STACK: u32 = 96;
    pub const RS64_MEC_P3_STACK: u32 = 97;
    pub const VPEC_FW1: u32 = 100;
    pub const VPEC_FW2: u32 = 101;
    pub const VPE: u32 = 102;
    pub const JPEG_RAM: u32 = 128;
}

/// Statuses sOS may answer with besides 0.
pub const ERR_UNKNOWN_COMMAND: u32 = 0x0000_0100;
pub const TEE_ERROR_NOT_SUPPORTED: u32 = 0xFFFF_000A;

/// Sizes and alignments.
pub const RING_SIZE: u32 = 0x1000;
pub const FRAME_SIZE: u32 = 64;
pub const CMD_BUF_SIZE: u32 = 1024;
/// The command buffer and the fence each get a page of their own.
pub const PAGE: u64 = 0x1000;
/// TMR size when there is no TOC to ask (`PSP_TMR_SIZE`, non-Aldebaran).
pub const DEFAULT_TMR_SIZE: u32 = 0x40_0000;
/// TMR alignment the Linux driver uses (`PSP_TMR_ALIGNMENT`).
pub const TMR_ALIGN: u64 = 0x10_0000;

/// Offsets inside the 1 KiB `psp_gfx_cmd_resp`.
const CMD_ID: usize = 8;
const CMD_BODY: usize = 28;
const RESP: usize = 864;

/// A command for the kernel-mode ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Parse the TOC at `addr` (`size` bytes); the answer carries the TMR size.
    LoadToc { addr: u64, size: u32 },
    /// Give sOS its trusted memory region: GPU address `mc`, and the same
    /// memory's system physical address `system_pa` (virt_phy_addr = 1).
    SetupTmr { mc: u64, size: u32, system_pa: u64 },
    /// Check and install one engine firmware image of `fw_type`.
    LoadIpFw { addr: u64, size: u32, fw_type: u32 },
    /// All RLC-autoloaded graphics firmware is in; start the RLC.
    AutoloadRlc,
    DestroyTmr,
}

impl Command {
    pub fn id(&self) -> u32 {
        match self {
            Command::LoadToc { .. } => cmd::LOAD_TOC,
            Command::SetupTmr { .. } => cmd::SETUP_TMR,
            Command::LoadIpFw { .. } => cmd::LOAD_IP_FW,
            Command::AutoloadRlc => cmd::AUTOLOAD_RLC,
            Command::DestroyTmr => cmd::DESTROY_TMR,
        }
    }

    /// The 1 KiB command buffer. `buf_size`, `buf_version` and the RBI-only
    /// response fields stay 0, as the GPCOM ring expects.
    pub fn encode(&self) -> [u8; CMD_BUF_SIZE as usize] {
        let mut b = [0u8; CMD_BUF_SIZE as usize];
        let mut put = |i: usize, v: u32| b[CMD_BODY + i * 4..CMD_BODY + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        match *self {
            Command::LoadToc { addr, size } => {
                put(0, addr as u32);
                put(1, (addr >> 32) as u32);
                put(2, size);
            }
            Command::SetupTmr { mc, size, system_pa } => {
                put(0, mc as u32);
                put(1, (mc >> 32) as u32);
                put(2, size);
                put(3, 1 << 1); // virt_phy_addr: both addresses given
                put(4, system_pa as u32);
                put(5, (system_pa >> 32) as u32);
            }
            Command::LoadIpFw { addr, size, fw_type } => {
                put(0, addr as u32);
                put(1, (addr >> 32) as u32);
                put(2, size);
                put(3, fw_type);
            }
            Command::AutoloadRlc | Command::DestroyTmr => {}
        }
        b[CMD_ID..CMD_ID + 4].copy_from_slice(&self.id().to_le_bytes());
        b
    }
}

/// `psp_gfx_resp`, the part of the command buffer sOS writes back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Response {
    pub status: u32,
    pub session_id: u32,
    /// Where LOAD_IP_FW put the firmware inside the TMR.
    pub fw_addr: u64,
    /// TMR size LOAD_TOC asks for.
    pub tmr_size: u32,
}

impl Response {
    pub fn decode(buf: &[u8; CMD_BUF_SIZE as usize]) -> Response {
        let w = |i: usize| u32::from_le_bytes(buf[RESP + i * 4..RESP + i * 4 + 4].try_into().unwrap());
        Response { status: w(0), session_id: w(1), fw_addr: w(2) as u64 | (w(3) as u64) << 32, tmr_size: w(4) }
    }
}

/// `psp_gfx_rb_frame` (64 bytes).
pub fn encode_frame(cmd_buf: u64, fence: u64, fence_value: u32) -> [u8; FRAME_SIZE as usize] {
    let mut f = [0u8; FRAME_SIZE as usize];
    let mut put = |i: usize, v: u32| f[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    put(0, cmd_buf as u32);
    put(1, (cmd_buf >> 32) as u32);
    put(2, 0); // cmd_buf_size: left 0 on the GPCOM ring
    put(3, fence as u32);
    put(4, (fence >> 32) as u32);
    put(5, fence_value);
    f
}

/// The memory the PSP ring needs, all GPU addresses, each page aligned:
/// the ring (4 KiB), one command buffer page and one fence page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingMemory {
    pub ring: u64,
    pub cmd_buf: u64,
    pub fence: u64,
}

/// How long to wait. Each poll reads once and then waits `poll_us`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// Mailbox polls (ring create / destroy).
    pub mailbox: u32,
    /// Fence polls per command.
    pub fence: u32,
    pub poll_us: u32,
}

impl Default for Budget {
    /// The Linux driver's values: mailbox waits are `usec_timeout` (100 000)
    /// polls 1 us apart (100 ms); command fences `psp_timeout` (20 000) polls
    /// 150-300 us apart (3-6 s). `poll_us` is the fence spacing; mailbox polls
    /// wait 1 us.
    fn default() -> Budget { Budget { mailbox: 100_000, fence: 20_000, poll_us: 150 } }
}

/// One PSP's kernel-mode ring.
pub struct Psp {
    mp0: Segments,
    mem: RingMemory,
    fence_value: u32,
    pub budget: Budget,
    /// Commands sent so far (for the census / receipts).
    pub sent: u32,
    /// Fail on a non-zero response status (see [`Response::ok`]). Off by
    /// default, as in the Linux driver.
    pub strict: bool,
}

impl Psp {
    pub fn new(mp0: Segments, mem: RingMemory) -> Result<Psp, Error> {
        if mem.ring % PAGE != 0 || mem.cmd_buf % PAGE != 0 || mem.fence % PAGE != 0 {
            return Err(Error::Align);
        }
        Ok(Psp { mp0, mem, fence_value: 0, budget: Budget::default(), sent: 0, strict: false })
    }

    fn r(&self, dword: u32) -> u32 { self.mp0.reg(0, dword) }

    /// sOS version, or `None` if the trusted OS is not running.
    pub fn sos_alive(&self, m: &mut impl Mmio) -> Option<u32> {
        match m.read(self.r(reg::C2PMSG_81)) {
            0 => None,
            v => Some(v),
        }
    }

    /// Wait, as Linux's `psp_wait_for` does, until C2PMSG_64 shows the
    /// response flag with status 0. A non-zero status keeps it waiting; if it
    /// never clears, the error carries the last status seen.
    fn wait_mailbox(&self, m: &mut impl Mmio, d: &mut impl Delay, what: u32) -> Result<(), Error> {
        let at = self.r(reg::C2PMSG_64);
        let mut last = 0;
        for _ in 0..self.budget.mailbox.max(1) {
            last = m.read(at);
            if last & RESP_MASK == RESP_FLAG {
                return Ok(());
            }
            d.delay_us(1);
        }
        match last & 0xFFFF {
            status if last & RESP_FLAG != 0 && status != 0 => Err(Error::Psp { cmd: what, status }),
            _ => Err(Error::Timeout(at)),
        }
    }

    /// Hand sOS the kernel-mode ring. Fails with [`Error::SosNotAlive`] when
    /// the platform did not start the PSP's trusted OS.
    pub fn ring_create(&mut self, m: &mut impl Mmio, mem: &mut impl GpuMem, d: &mut impl Delay) -> Result<(), Error> {
        if self.sos_alive(m).is_none() {
            return Err(Error::SosNotAlive);
        }
        // sOS must be idle (response flag up, status 0) before a new ring.
        self.wait_mailbox(m, d, ctrl::INIT_GPCOM_RING)?;
        mem.write(self.mem.ring, &[0u8; RING_SIZE as usize]);
        mem.write_u32(self.mem.fence, 0);
        mem.flush();
        m.write(self.r(reg::C2PMSG_69), self.mem.ring as u32);
        m.write(self.r(reg::C2PMSG_70), (self.mem.ring >> 32) as u32);
        m.write(self.r(reg::C2PMSG_71), RING_SIZE);
        m.write(self.r(reg::C2PMSG_64), ctrl::RING_TYPE_KM << 16);
        // The mailbox needs a moment before it shows the new command's state.
        d.delay_us(20_000);
        self.wait_mailbox(m, d, ctrl::INIT_GPCOM_RING)
    }

    /// Take the ring back (before unload, suspend or a reset).
    pub fn ring_stop(&mut self, m: &mut impl Mmio, d: &mut impl Delay) -> Result<(), Error> {
        m.write(self.r(reg::C2PMSG_64), ctrl::DESTROY_RINGS);
        d.delay_us(20_000);
        self.wait_mailbox(m, d, ctrl::DESTROY_RINGS)
    }

    /// Send one command and wait for its fence. A non-zero status comes back
    /// in the [`Response`]: some sOS versions leave garbage there on success,
    /// so the caller decides (see [`Response::ok`]).
    pub fn submit(&mut self, m: &mut impl Mmio, mem: &mut impl GpuMem, d: &mut impl Delay, c: Command) -> Result<Response, Error> {
        let buf = c.encode();
        mem.write(self.mem.cmd_buf, &[0u8; PAGE as usize]);
        mem.write(self.mem.cmd_buf, &buf);

        let ring_dw = RING_SIZE / 4;
        let frame_dw = FRAME_SIZE / 4;
        let wptr = m.read(self.r(reg::C2PMSG_67));
        if wptr % frame_dw != 0 || wptr >= ring_dw {
            return Err(Error::Psp { cmd: c.id(), status: wptr });
        }
        self.fence_value = self.fence_value.wrapping_add(1).max(1);
        let frame = encode_frame(self.mem.cmd_buf, self.mem.fence, self.fence_value);
        mem.write(self.mem.ring + wptr as u64 * 4, &frame);
        mem.flush();
        m.write(self.r(reg::C2PMSG_67), (wptr + frame_dw) % ring_dw);
        self.sent += 1;

        for _ in 0..self.budget.fence.max(1) {
            mem.invalidate();
            if mem.read_u32(self.mem.fence) == self.fence_value {
                let mut out = [0u8; CMD_BUF_SIZE as usize];
                mem.read(self.mem.cmd_buf, &mut out);
                return Ok(Response::decode(&out));
            }
            d.delay_us(self.budget.poll_us);
        }
        Err(Error::Timeout(self.r(reg::C2PMSG_67)))
    }

    fn submit_ok(&mut self, m: &mut impl Mmio, mem: &mut impl GpuMem, d: &mut impl Delay, c: Command) -> Result<Response, Error> {
        let r = self.submit(m, mem, d, c)?;
        if self.strict { r.ok(c.id()) } else { Ok(r) }
    }

    /// LOAD_TOC: returns the TMR size sOS wants (or [`DEFAULT_TMR_SIZE`] when
    /// it answers 0). `addr` holds a copy of the TOC payload.
    pub fn load_toc(&mut self, m: &mut impl Mmio, mem: &mut impl GpuMem, d: &mut impl Delay, addr: u64, size: u32) -> Result<u32, Error> {
        if addr % PAGE != 0 || size == 0 {
            return Err(Error::Align);
        }
        let r = self.submit_ok(m, mem, d, Command::LoadToc { addr, size })?;
        Ok(if r.tmr_size == 0 { DEFAULT_TMR_SIZE } else { r.tmr_size })
    }

    /// SETUP_TMR: the region must be 4 KiB granular and 1 MiB aligned (what
    /// the Linux driver allocates; AMD's engineers say they prefer natural
    /// alignment, see [`tmr_naturally_aligned`]).
    pub fn setup_tmr(&mut self, m: &mut impl Mmio, mem: &mut impl GpuMem, d: &mut impl Delay, mc: u64, size: u32, system_pa: u64) -> Result<(), Error> {
        if !tmr_aligned(mc, size) || system_pa % PAGE != 0 {
            return Err(Error::Align);
        }
        self.submit_ok(m, mem, d, Command::SetupTmr { mc, size, system_pa }).map(|_| ())
    }

    /// LOAD_IP_FW: returns where in the TMR sOS put the image.
    pub fn load_ip_fw(&mut self, m: &mut impl Mmio, mem: &mut impl GpuMem, d: &mut impl Delay, addr: u64, size: u32, fw_type: u32) -> Result<u64, Error> {
        if addr == 0 {
            return Err(Error::BadArgument);
        }
        self.load_ip_fw_any(m, mem, d, addr, size, fw_type)
    }

    /// LOAD_IP_FW where address 0 is allowed: it tells PSP to take the image
    /// from the platform firmware (IFWI) instead.
    pub fn load_ip_fw_any(&mut self, m: &mut impl Mmio, mem: &mut impl GpuMem, d: &mut impl Delay, addr: u64, size: u32, fw_type: u32) -> Result<u64, Error> {
        if addr % PAGE != 0 || size == 0 {
            return Err(Error::Align);
        }
        self.submit_ok(m, mem, d, Command::LoadIpFw { addr, size, fw_type }).map(|r| r.fw_addr)
    }

    pub fn autoload_rlc(&mut self, m: &mut impl Mmio, mem: &mut impl GpuMem, d: &mut impl Delay) -> Result<(), Error> {
        self.submit_ok(m, mem, d, Command::AutoloadRlc).map(|_| ())
    }

    pub fn destroy_tmr(&mut self, m: &mut impl Mmio, mem: &mut impl GpuMem, d: &mut impl Delay) -> Result<(), Error> {
        self.submit_ok(m, mem, d, Command::DestroyTmr).map(|_| ())
    }
}

impl Response {
    /// Treat a non-zero status as failure. The Linux driver (outside SR-IOV)
    /// only warns and carries on, because some sOS builds leave the field dirty
    /// on success, so [`Psp`] does the same by default (`strict = false`); the
    /// status still comes back for the census.
    pub fn ok(self, cmd: u32) -> Result<Response, Error> {
        match self.status {
            0 => Ok(self),
            status => Err(Error::Psp { cmd, status }),
        }
    }
}

/// Is `[mc, mc + size)` a valid TMR: 4 KiB granular and [`TMR_ALIGN`] (1 MiB)
/// aligned, as the Linux driver allocates it (`PSP_TMR_ALIGNMENT`)?
pub fn tmr_aligned(mc: u64, size: u32) -> bool {
    size != 0 && size as u64 % PAGE == 0 && mc % TMR_ALIGN == 0
}

/// The alignment AMD's hardware engineers prefer (a start that divides by the
/// size, rounded to a power of two). Allocators should aim for it.
pub fn tmr_naturally_aligned(mc: u64, size: u32) -> bool {
    tmr_aligned(mc, size) && mc % (size as u64).next_power_of_two().max(TMR_ALIGN) == 0
}

/// Wait for the bootloader mailbox to be ready (dGPU path, kept for parts
/// where sOS is loaded by the driver; APUs never need it).
pub fn wait_bootloader(m: &mut impl Mmio, mp0: Segments, budget: u32) -> Result<(), Error> {
    wait_reg(m, mp0.reg(0, reg::C2PMSG_35), 0x8000_0000, 0x8000_0000, budget).map(|_| ())
}
