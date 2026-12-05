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
/// Version-one observed PCI/BOOT0 identity query. Arguments are (1, 0, 0).
pub const NVK_IDENTITY_OP: u64 = 0x4e56_4901;
/// Native NVK service inventory v1. arg0 = 1, arg1 = selector, arg2 = 0.
/// Each selector returns one tagged word; callers must serialize requests on
/// the PD53 inbox, which has no request ID. Zero means not yet supported.
pub const NVK_CAPABILITY_OP: u64 = 0x4e56_4301;
pub const NVK_CAPABILITY_VERSION: u64 = 1;
pub const NVK_CAP_SERVICE_EPOCH: u64 = 0;
pub const NVK_CAP_ENGINES: u64 = 1;
pub const NVK_CAP_VRAM_BYTES: u64 = 2;
pub const NVK_CAP_GART_BYTES: u64 = 3;
pub const NVK_CAP_VA_BYTES: u64 = 4;
pub const NVK_CAP_SYNC: u64 = 5;
const NVK_CAP_TAG: u64 = 0x4b10_0000_0000_0000;
const NVK_CAP_VALUE_MASK: u64 = 0x0000_ffff_ffff_ffff;

/// Only the service epoch is currently exposed. Diagnostic allocations,
/// channels and fences are not client-owned nvkmd resources.
pub fn nvk_capability_reply(arg0: u64, arg1: u64, arg2: u64, service_epoch: Option<u64>) -> u64 {
    if arg0 != NVK_CAPABILITY_VERSION || arg2 != 0 || arg1 > NVK_CAP_SYNC {
        return u64::MAX;
    }
    let Some(epoch) = service_epoch.filter(|epoch| *epoch != 0 && *epoch <= NVK_CAP_VALUE_MASK) else {
        return 0;
    };
    let value = if arg1 == NVK_CAP_SERVICE_EPOCH { epoch } else { 0 };
    NVK_CAP_TAG | (arg1 << 48) | value
}

/// Tag distinguishes identity from legacy refusal and unobserved (zero).
pub fn nvk_identity_word(vendor: u16, product: u16, bus: u8, devfn: u8, chipset: u16) -> u64 {
    if chipset > 0x1ff { return 0; }
    (0x4eu64 << 57) | (u64::from(chipset) << 48) | (u64::from(bus) << 40)
        | (u64::from(devfn) << 32) | (u64::from(vendor) << 16) | u64::from(product)
}

pub const SWEEP_STATUS_OP: u64 = 0x4e56_5302;
/// PD53 -> Bell: RM has published ELD for this display/head; Bell must verify
/// the routed HDA pin before display audio may be enabled.
pub const HDA_ELD_VERIFY_OP: u64 = 0x4e56_4844;
pub const HDA_ELD_VERIFY_VERSION: u64 = 1;
pub const HDA_ELD_VERIFIED: u64 = 0x4844_4100_0000_0000;
pub const HDA_ELD_REPLY_MASK: u64 = 0xffff_ff00_0000_0000;
/// PD53 -> Bell after R535 audio enable: run a bounded standard-HDA stream test.
pub const HDA_PCM_QUALIFY_OP: u64 = 0x4e56_5043;
pub const HDA_PCM_SILENT: u64 = 0;
pub const HDA_PCM_TONE: u64 = 1;
pub const HDA_PCM_QUALIFIED: u64 = 0x5043_4d00_0000_0000;
/// Bell holds this read-only domain route solely to observe PD53's lifecycle.
pub const BELL_GPU_STATE_SLOT: u64 = 280;
/// PD53 -> Bell after RM audio enable: activate the persistent display sink.
pub const HDA_ROUTE_OPEN_OP: u64 = 0x4e56_4852;
pub const HDA_ROUTE_CLOSE_OP: u64 = 0x4e56_4843;
pub const HDA_ROUTE_READY: u64 = 0x4844_5200_0000_0000;
pub const HDA_ROUTE_CLOSED: u64 = 0x4844_4300_0000_0000;
/// The ACPI service's route to PD53, for `WAKE_OP` (BOOT grants it when both run).
pub const ACPI_SLOT: u64 = 63;
/// Power broker -> PD53 (hybrid graphics): the GPU is powered, take the lease.
/// arg0 = WAKE_VERSION, arg1 = the generation the broker read from `lease(SLOT)`,
/// arg2 = 0. PD53 answers one word after its `lease_claim`: WAKE_STARTED, or the
/// `pci_command::LEASE_*` refusal status. A dormant PD53 makes no device call before it.
pub const WAKE_OP: u64 = 0x4e56_574b;
pub const WAKE_VERSION: u64 = 1;
pub const WAKE_STARTED: u64 = 0;
/// A sequence occupies 47 bits of a status receipt, below the reply tag.
pub const SWEEP_MAX_SEQUENCE: u64 = (1 << 47) - 1;
const SWEEP_STATUS_TAG: u64 = 1 << 63;
pub const COPY_ENGINE_COUNT: u8 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SweepRequest {
    pub sequence: u64,
    pub seed: u8,
    pub engine: Option<u8>,
}

impl SweepRequest {
    pub fn from_message(message: crate::PdxMessage) -> Option<Self> {
        if message.type_id != SWEEP_OP || !(1..=SWEEP_MAX_SEQUENCE).contains(&message.arg0)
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

/// Zero asks for the calling Spindle's latest accepted request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SweepQuery(pub u64);

impl SweepQuery {
    pub fn from_message(message: crate::PdxMessage) -> Option<Self> {
        if message.type_id != SWEEP_STATUS_OP || message.arg0 > SWEEP_MAX_SEQUENCE
            || message.arg1 != 0 || message.arg2 != 0
            || !crate::app_catalog::SPINDLE_TARGETS.contains(&message.caller_pd)
        {
            return None;
        }
        Some(Self(message.arg0))
    }

    pub fn matches(self, status: SweepStatus) -> bool { self.0 == 0 || self.0 == status.sequence }

    pub fn enqueue(self) -> Result<u64, u64> {
        crate::pdx_call_checked(SWEEP_SLOT, SWEEP_STATUS_OP, self.0, 0, 0)
    }

    /// The reply tag distinguishes a status from the unsigned sweep ACK.
    pub fn reply(word: u64) -> u64 { SWEEP_STATUS_TAG | word }

    pub fn is_reply(word: u64) -> bool { word & SWEEP_STATUS_TAG != 0 && word != u64::MAX }

    /// A legacy responder returns all ones. Only a tagged empty reply means
    /// no matching status exists for this caller.
    pub fn decode_reply(self, reply: u64) -> Result<Option<SweepStatus>, u64> {
        if !Self::is_reply(reply) { return Err(u64::MAX); }
        let word = reply & !SWEEP_STATUS_TAG;
        if word == 0 { return Ok(None); }
        SweepStatus::decode(word).filter(|&status| self.matches(status)).map(Some).ok_or(u64::MAX)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SweepPhase {
    Accepted, DeviceCheck, VtdPreflight, Route, Prepare, Publish, Verify, Retire, Complete,
}

impl SweepPhase {
    const ALL: [Self; 9] = [
        Self::Accepted, Self::DeviceCheck, Self::VtdPreflight, Self::Route, Self::Prepare,
        Self::Publish, Self::Verify, Self::Retire, Self::Complete,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SweepOutcome { Running, Stopped, Complete, Skipped }

impl SweepOutcome {
    const ALL: [Self; 4] = [Self::Running, Self::Stopped, Self::Complete, Self::Skipped];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SweepReason {
    None, Vtd, Rm, Rpc, Timeout, GpuEvent, Timer, DataMismatch, GuardChanged,
    EngineUnsupported, Resource, Device, Protocol, ServiceFault, VtdPending, VtdUnstable,
}

impl SweepReason {
    const ALL: [Self; 16] = [
        Self::None, Self::Vtd, Self::Rm, Self::Rpc, Self::Timeout, Self::GpuEvent, Self::Timer,
        Self::DataMismatch, Self::GuardChanged, Self::EngineUnsupported, Self::Resource,
        Self::Device, Self::Protocol, Self::ServiceFault, Self::VtdPending, Self::VtdUnstable,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SweepDetail {
    None, Layout, Tables, ChannelMemory, AddressSpace, Tlb, Channel, CopyEngine, Ring,
    ClassList, EngineRoute, MethodBuffer,
}

impl SweepDetail {
    const ALL: [Self; 12] = [
        Self::None, Self::Layout, Self::Tables, Self::ChannelMemory, Self::AddressSpace,
        Self::Tlb, Self::Channel, Self::CopyEngine, Self::Ring, Self::ClassList,
        Self::EngineRoute, Self::MethodBuffer,
    ];
}

/// The retained snapshot of one accepted request. Completed passes are
/// counted within that batch. Detail identifies a failed probe substep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SweepStatus {
    pub sequence: u64,
    pub phase: SweepPhase,
    pub outcome: SweepOutcome,
    pub reason: SweepReason,
    pub detail: SweepDetail,
    pub completed_passes: u8,
}

impl SweepStatus {
    pub fn encode(self) -> Option<u64> {
        if !(1..=SWEEP_MAX_SEQUENCE).contains(&self.sequence) || self.completed_passes > 2 {
            return None;
        }
        Some(self.sequence << 16 | (self.phase as u64) << 12 | (self.outcome as u64) << 10
            | (self.reason as u64) << 6 | (self.detail as u64) << 2 | u64::from(self.completed_passes))
    }

    pub fn decode(word: u64) -> Option<Self> {
        let sequence = word >> 16;
        if !(1..=SWEEP_MAX_SEQUENCE).contains(&sequence) || word & 3 == 3 { return None; }
        let status = Self {
            sequence,
            phase: *SweepPhase::ALL.get((word >> 12 & 0xf) as usize)?,
            outcome: SweepOutcome::ALL[(word >> 10 & 3) as usize],
            reason: *SweepReason::ALL.get((word >> 6 & 0xf) as usize)?,
            detail: *SweepDetail::ALL.get((word >> 2 & 0xf) as usize)?,
            completed_passes: (word & 3) as u8,
        };
        if status.outcome == SweepOutcome::Complete {
            return (status.phase == SweepPhase::Complete && status.completed_passes == 2
                && status.reason == SweepReason::None).then_some(status);
        }
        (status.phase != SweepPhase::Complete).then_some(status)
    }
}

#[cfg(test)]
mod sweep_tests {
    use super::*;

    #[test]
    fn status_query_matches_only_the_callers_requested_sequence() {
        let mut message = crate::PdxMessage {
            type_id: SWEEP_STATUS_OP, arg0: SWEEP_MAX_SEQUENCE, arg1: 0, arg2: 0,
            caller_pd: crate::app_catalog::SPINDLE_TARGETS[0], caller_task: 1,
        };
        let query = SweepQuery::from_message(message).unwrap();
        let status = SweepStatus {
            sequence: SWEEP_MAX_SEQUENCE, phase: SweepPhase::Prepare, outcome: SweepOutcome::Stopped,
            reason: SweepReason::Rm, detail: SweepDetail::AddressSpace, completed_passes: 1,
        };
        let word = status.encode().unwrap();
        assert_eq!(SweepStatus::decode(word), Some(status));
        assert_eq!(query.decode_reply(SweepQuery::reply(word)), Ok(Some(status)));
        assert_eq!(query.decode_reply(SweepQuery::reply(0)), Ok(None));
        assert!(query.decode_reply(status.sequence).is_err());
        assert!(query.decode_reply(u64::MAX).is_err());
        assert!(SweepQuery(status.sequence - 1).decode_reply(SweepQuery::reply(word)).is_err());
        let complete = SweepStatus { phase: SweepPhase::Complete, outcome: SweepOutcome::Complete,
            reason: SweepReason::None, completed_passes: 2, ..status };
        assert_eq!(SweepStatus::decode(complete.encode().unwrap()), Some(complete));
        assert_eq!(SweepStatus::decode(SweepStatus { completed_passes: 1, ..complete }.encode().unwrap()), None);
        assert!(query.matches(status));
        assert!(SweepQuery(0).matches(status));
        assert!(!SweepQuery(status.sequence - 1).matches(status));
        assert_eq!(SweepStatus::decode(0), None);
        assert_eq!(SweepStatus::decode(u64::MAX), None);
        assert_eq!(SweepStatus { completed_passes: 3, ..status }.encode(), None);

        message.arg0 += 1;
        assert_eq!(SweepQuery::from_message(message), None);
        message.arg0 = 0;
        message.arg2 = 1;
        assert_eq!(SweepQuery::from_message(message), None);
        message.arg2 = 0;
        message.caller_pd = 13;
        assert_eq!(SweepQuery::from_message(message), None);
    }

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
/// Read PCIe state for the held NVIDIA GPU without changing its configuration.
pub const QUERY_PCIE_STATUS: u64 = 6;
/// Read-only kernel BAR0 receipt after the caller has disabled GPU Bus Master.
/// Default-off kernel diagnostic; no reset, DMA release, or reuse authority.
pub const QUERY_BAR0_POST_UNLOAD: u64 = 7;
/// Opt-in x17 diagnostic. Starts one guarded function-level reset; the old DMA
/// pool stays mapped and reserved. The companion query only reads PCI config.
pub const QUERY_FLR_BEGIN: u64 = 8;
pub const QUERY_FLR_PCI_AFTER: u64 = 9;
/// Restore only the pre-FLR BAR values and Memory decode after the PCI receipt.
/// Bus Master stays off and DMA remains reserved.
pub const QUERY_FLR_RESTORE_BARS: u64 = 10;
/// Restore the original VT-d requester context after a proven detach.
/// PCI Bus Master and DMA reuse remain disabled.
pub const QUERY_FLR_VTD_REATTACH: u64 = 11;
/// Grant one fresh firmware epoch to the same PD after full reset and VT-d proof.
pub const QUERY_FRESH_EPOCH: u64 = 12;
/// Read the current admitted firmware generation for distinct copy fences.
/// A reset in progress has no active generation and returns an error.
pub const QUERY_CURRENT_EPOCH: u64 = 13;
/// Opt-in BAR3 diagnostic ABI. MAP takes the firmware epoch and one verified
/// BAR2 VMA offset, then returns [VA, bytes, epoch, offset]. RELEASE takes
/// the same epoch and zero for the offset. Both require the GPU's PCI slot.
pub const QUERY_BAR3_PAGE_MAP: u64 = 14;
pub const QUERY_BAR3_PAGE_RELEASE: u64 = 15;
/// Report the BOOT-measured BAR3 extent after a live decode check.
pub const QUERY_BAR3_RESOURCE_BYTES: u64 = 16;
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

/// A single PCIe config observation. A clear Transactions Pending bit includes
/// no guarantee about posted writes or future DMA from an enabled device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcieStatus {
    pub capability: u8,
    pub device_capabilities: u32,
    pub device_status: u16,
    pub command: u16,
}

impl PcieStatus {
    pub fn transaction_pending(self) -> bool { self.device_status & (1 << 5) != 0 }
    pub fn bus_master_enabled(self) -> bool { self.command & crate::pci_command::BUS_MASTER != 0 }
}

#[cfg(target_arch = "x86_64")]
pub fn pcie_status(slot: u64) -> Result<PcieStatus, u64> {
    use crate::pci_command::IO;

    let [capability, device_capabilities, device_status, command] = query(slot, QUERY_PCIE_STATUS)?;
    if !(0x40..=0xf4).contains(&capability) || capability & 3 != 0 {
        return Err(IO);
    }
    Ok(PcieStatus {
        capability: capability as u8,
        device_capabilities: device_capabilities.try_into().map_err(|_| IO)?,
        device_status: device_status.try_into().map_err(|_| IO)?,
        command: command.try_into().map_err(|_| IO)?,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PostUnloadBar0 {
    pub boot0: u32,
    pub wpr2_hi: u32,
    pub gsp_riscv_cpuctl: u32,
    pub flush_low: u32,
}

#[cfg(target_arch = "x86_64")]
pub fn post_unload_bar0(slot: u64) -> Result<PostUnloadBar0, u64> {
    let [boot0, wpr2_hi, gsp_riscv_cpuctl, flush_low] = query(slot, QUERY_BAR0_POST_UNLOAD)?;
    Ok(PostUnloadBar0 {
        boot0: boot0.try_into().map_err(|_| crate::pci_command::IO)?,
        wpr2_hi: wpr2_hi.try_into().map_err(|_| crate::pci_command::IO)?,
        gsp_riscv_cpuctl: gsp_riscv_cpuctl.try_into().map_err(|_| crate::pci_command::IO)?,
        flush_low: flush_low.try_into().map_err(|_| crate::pci_command::IO)?,
    })
}

#[cfg(target_arch = "x86_64")]
pub fn flr_begin(slot: u64) -> Result<[u64; 4], u64> {
    query(slot, QUERY_FLR_BEGIN)
}

#[cfg(target_arch = "x86_64")]
pub fn flr_pci_after(slot: u64) -> Result<[u64; 4], u64> {
    query(slot, QUERY_FLR_PCI_AFTER)
}

#[cfg(target_arch = "x86_64")]
pub fn flr_restore_bars(slot: u64) -> Result<[u64; 4], u64> {
    query(slot, QUERY_FLR_RESTORE_BARS)
}

#[cfg(target_arch = "x86_64")]
pub fn flr_vtd_reattach(slot: u64) -> Result<[u64; 4], u64> {
    query(slot, QUERY_FLR_VTD_REATTACH)
}

#[cfg(target_arch = "x86_64")]
pub fn fresh_epoch(slot: u64) -> Result<[u64; 4], u64> {
    query(slot, QUERY_FRESH_EPOCH)
}

#[cfg(target_arch = "x86_64")]
pub fn current_epoch(slot: u64) -> Result<u64, u64> {
    let [epoch, _, _, _] = query(slot, QUERY_CURRENT_EPOCH)?;
    if epoch == 0 { Err(crate::pci_command::IO) } else { Ok(epoch) }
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
mod nvk_capability_tests {
    use super::*;

    #[test]
    fn versioned_inventory_is_conservative() {
        let epoch = 7;
        assert_eq!(nvk_capability_reply(1, NVK_CAP_SERVICE_EPOCH, 0, Some(epoch)), 0x4b10_0000_0000_0007);
        for selector in NVK_CAP_ENGINES..=NVK_CAP_SYNC {
            assert_eq!(nvk_capability_reply(1, selector, 0, Some(epoch)), 0x4b10_0000_0000_0000 | selector << 48);
        }
        assert_eq!(nvk_capability_reply(2, 0, 0, Some(epoch)), u64::MAX);
        assert_eq!(nvk_capability_reply(1, 6, 0, Some(epoch)), u64::MAX);
        assert_eq!(nvk_capability_reply(1, 0, 1, Some(epoch)), u64::MAX);
        assert_eq!(nvk_capability_reply(1, 0, 0, None), 0);
        assert_eq!(nvk_capability_reply(1, 0, 0, Some(0)), 0);
        assert_eq!(nvk_capability_reply(1, 0, 0, Some(1 << 48)), 0);
    }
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

#[path = "nvk_resource.rs"]
pub mod resource;

#[path = "nvk_submit.rs"]
pub mod submit;

#[path = "nvk_resource_v2.rs"]
pub mod resource_v2;

#[path = "nvk_submit_v2.rs"]
pub mod submit_v2;
