// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! `sexgpu-nv`, the NVIDIA GPU service (stage N4b of
//! docs/handoff/NVIDIA_GSP_BRINGUP_2026_11_19.md): what BOOT hands it.
//!
//! BOOT starts it only when the boot entry lists its module ("SexOS with NVIDIA GPU").
//! It then leaves the NVIDIA GPU powered (no D3 park) and leases it here instead of
//! to Display: a view of all of BAR0, the memory and bus-master command bits, one DMA
//! pool for GSP-RM's boot, and the firmware pack (a boot module) read only.

/// Fixed domain id, after Cufflinks (52).
pub const GPU_PD: u32 = 53;
/// Core organ: the display stack this service will feed (sexdisplay holds key 1).
pub const GPU_KEY: u8 = 1;
/// Boot module names.
pub const SERVICE_MODULE: &str = "/sexgpu-nv";
/// An 8.3 name: installed systems keep it on the EFI system partition
/// (`/EFI/SEXOS/NVGSP.PAK`), where SexOS writes short names only.
pub const FIRMWARE_MODULE: &str = "NVGSP.PAK";
/// The GPU's lease (also `sex_hwdb::manifest::GPU`'s slot).
pub const SLOT: u64 = 16;
/// The DMA pool: the service's ordinary pool slot.
pub const SLOT_DMA: u64 = crate::SLOT_DMA_REGION;
pub const SLOT_FIRMWARE: u64 = 24;
/// BOOT grants Spindle the control route when the NVIDIA service is present.
pub const SWEEP_SLOT: u64 = 265;
pub const SWEEP_OP: u64 = 0x4e56_5301;
pub const COPY_ENGINE_COUNT: u8 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SweepRequest {
    pub sequence: u64,
    pub seed: u8,
    pub engine: Option<u8>,
}

impl SweepRequest {
    pub fn from_message(message: crate::PdxMessage) -> Option<Self> {
        if message.type_id != SWEEP_OP || message.arg0 == 0
            || message.arg2 > u64::from(COPY_ENGINE_COUNT)
            || !crate::app_catalog::SPINDLE_TARGETS.contains(&message.caller_pd)
        {
            return None;
        }
        Some(Self {
            sequence: message.arg0,
            seed: u8::try_from(message.arg1).ok()?,
            engine: (message.arg2 as u8).checked_sub(1),
        })
    }

    pub fn enqueue(self) -> Result<u64, u64> {
        // Zero preserves the original automatic selection.
        let engine = self.engine.map_or(0, |index| u64::from(index) + 1);
        crate::pdx_call_checked(SWEEP_SLOT, SWEEP_OP, self.sequence, u64::from(self.seed), engine)
    }
}

#[cfg(test)]
mod sweep_tests {
    use super::*;

    #[test]
    fn only_catalogued_spindle_can_request_a_bounded_seed() {
        let mut message = crate::PdxMessage {
            type_id: SWEEP_OP, arg0: 1, arg1: 255, arg2: 0,
            caller_pd: crate::app_catalog::SPINDLE_TARGETS[0], caller_task: 1,
        };
        assert_eq!(SweepRequest::from_message(message), Some(SweepRequest { sequence: 1, seed: 255, engine: None }));
        message.arg1 = 256;
        assert_eq!(SweepRequest::from_message(message), None);
        message.arg1 = 255;
        message.arg2 = 10;
        assert_eq!(SweepRequest::from_message(message), Some(SweepRequest { sequence: 1, seed: 255, engine: Some(9) }));
        message.arg2 = 11;
        assert_eq!(SweepRequest::from_message(message), None);
        message.arg2 = 0;
        message.caller_pd = 13;
        assert_eq!(SweepRequest::from_message(message), None);
    }
}
/// All of BAR0 on Turing to Ada.
pub const REGISTER_BYTES: u64 = 16 << 20;
pub const DMA_REGION_ID: u32 = 0x4500;
/// GSP-RM 535's boot takes about 39 MiB of GPU-visible memory (the image alone is
/// 36 MiB); the rest is room for the message queues and the first RM objects.
pub const DMA_BYTES: u64 = 64 << 20;
pub const FIRMWARE_REGION_ID: u32 = 0x4501;
/// SYS_IDENTITY query: the GPU's BAR0, BAR1 and BAR3 bus addresses and its bus/devfn,
/// which GSP-RM must be told (`GSP_SET_SYSTEM_INFO`). Answers only an NVIDIA GPU lease.
pub const QUERY_BARS: u64 = 3;
/// Complete boot framebuffer count and the largest matching console geometry
/// on this GPU. A failed query means no complete classification is available.
pub const QUERY_BOOT_CONSOLE: u64 = 4;
/// Check every captured boot framebuffer against the held GPU's BAR bounds.
pub const QUERY_BOOT_FRAMEBUFFERS_DISJOINT: u64 = 5;
pub const MAX_BOOT_FRAMEBUFFERS: usize = 64;

/// What [`bars`] reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bars { pub bar0: u64, pub bar1: u64, pub bar3: u64, pub bus: u8, pub devfn: u8 }

/// The held GPU's BAR addresses and location.
#[cfg(target_arch = "x86_64")]
pub fn bars(slot: u64) -> Result<Bars, u64> {
    let [a,b,c,d] = query(slot, QUERY_BARS)?;
    if a == 0 || d > 0xffff { return Err(crate::pci_command::IO); }
    Ok(Bars { bar0: a, bar1: b, bar3: c, bus: (d >> 8) as u8, devfn: d as u8 })
}

pub struct ConsoleGeometry { pub base: u64, pub pitch: u64, pub height: u64 }

/// Unrelated framebuffer descriptors are retained privately by BOOT.
#[cfg(target_arch = "x86_64")]
pub fn boot_console(slot: u64, bars: Bars) -> Result<(u64, Option<ConsoleGeometry>), u64> {
    decode_console(bars, query(slot, QUERY_BOOT_CONSOLE)?)
}

/// Returns true only when the complete boot framebuffer inventory is disjoint
/// from this GPU's BARs. A false result indicates a possible overlap.
#[cfg(target_arch = "x86_64")]
pub fn boot_framebuffers_disjoint(slot: u64) -> Result<bool, u64> {
    match query(slot, QUERY_BOOT_FRAMEBUFFERS_DISJOINT)? {
        [1, 0, 0, 0] => Ok(true),
        [0, 0, 0, 0] => Ok(false),
        _ => Err(crate::pci_command::IO),
    }
}

fn decode_console(bars: Bars, words: [u64; 4]) -> Result<(u64, Option<ConsoleGeometry>), u64> {
    let [count, base, pitch, height] = words;
    let io = crate::pci_command::IO;
    if count > MAX_BOOT_FRAMEBUFFERS as u64 || bars.bar1 == 0 || bars.bar3 == 0 { return Err(io); }
    let legacy = bars.bar3.checked_add(16 << 20).ok_or(io)?;
    if base == 0 && pitch == 0 && height == 0 { return Ok((count, None)); }
    if count == 0 || base == 0 || pitch == 0 || height == 0 ||
        (base != bars.bar1 && base != legacy) { return Err(io); }
    if pitch.checked_mul(height).and_then(|size| base.checked_add(size - 1)).is_none() {
        return Err(io);
    }
    Ok((count, Some(ConsoleGeometry { base, pitch, height })))
}

#[cfg(target_arch = "x86_64")]
fn query(slot: u64, kind: u64) -> Result<[u64; 4], u64> {
    let (status, a, b, c, d): (u64, u64, u64, u64, u64);
    unsafe { core::arch::asm!("syscall",
        inlateout("rax") crate::pci_command::SYS_IDENTITY => status, in("rdi") slot,
        inlateout("rsi") kind => a, inlateout("rdx") 0u64 => b,
        inlateout("r10") 0u64 => c, inlateout("r8") 0u64 => d,
        out("rcx") _, out("r11") _, options(nostack)); }
    if status != 0 { return Err(status); }
    Ok([a,b,c,d])
}

#[cfg(test)]
mod console_tests {
    use super::*;
    #[test]
    fn malformed_console_reply_does_not_report_absence() {
        let bars = Bars { bar0: 0x1000, bar1: 0x4000, bar3: 0x8000, bus: 1, devfn: 0 };
        for words in [[65,0,0,0], [0,0x4000,4,1], [1,0,4,1], [1,0x5000,4,1], [1,0x4000,u64::MAX,2]] {
            assert!(decode_console(bars, words).is_err());
        }
        assert!(decode_console(bars, [3,0,0,0]).unwrap().1.is_none());
    }
}
