// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Private display and copy allocations in one GPU ownership epoch. The service
//! must retain one owner until confirmed hardware teardown/reset, and serialize
//! other VRAM allocations with it. Explicit staging methods use PRAMIN.
use crate::{boot::Report, head_state::HeadModes, layout::Range};
use crate::rm::StaticInfo;
use crate::Error;

pub const INSTANCE_SIZE: u64 = 65536;
pub const COPY_BATCH_BYTES: u64 = 8 * 4096;
pub const GR_CONTEXT_SLOTS: usize = 32;

// The ONN R535 second-stage stream binds C67E A8R8G8B8 (format 0xcf).
// Every visible pixel must carry opaque alpha, including the black bar.
const SCANOUT_BARS_ARGB: [u32; 8] = [
    0xffff_ffff, 0xffff_ff00, 0xff00_ffff, 0xff00_ff00,
    0xffff_00ff, 0xffff_0000, 0xff00_00ff, 0xff00_0000,
];

fn scanout_bar_pixel(x: u64, width: u64) -> u32 {
    SCANOUT_BARS_ARGB[(x * SCANOUT_BARS_ARGB.len() as u64 / width) as usize]
}

fn second_bar_pixel(x: u64, width: u64) -> u32 {
    SCANOUT_BARS_ARGB[SCANOUT_BARS_ARGB.len() - 1
        - (x * SCANOUT_BARS_ARGB.len() as u64 / width) as usize]
}

#[derive(Debug)]
pub struct DisplayInstance {
    address: u64,
    ramht_attempted: bool,
    pub(crate) channels_reserved: bool,
    pub(crate) tmds_attempted: bool,
    pub(crate) registration: crate::display::CommonStage,
}

impl DisplayInstance {
    pub fn address(&self) -> u64 { self.address }

    /// The extent that other service-owned allocations must exclude.
    pub fn extent(&self) -> Range { Range { addr: self.address, size: INSTANCE_SIZE } }
}

#[derive(Debug)]
pub struct LinearScanout {
    extent: Range,
    pitch_bytes: u32,
    width: u16,
    height: u16,
    content: ScanoutContent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScanoutContent {
    Unstaged,
    Incomplete,
    TestBars,
    DesktopRows { generation: u64, next_row: u16 },
    DesktopComplete { generation: u64 },
}

impl LinearScanout {
    pub fn extent(&self) -> Range { self.extent }
    pub fn pitch_bytes(&self) -> u32 { self.pitch_bytes }

    fn require_bindable(&self) -> Result<(), Error> {
        if matches!(self.content, ScanoutContent::Incomplete | ScanoutContent::DesktopRows { .. }) {
            return Err(Error::Gsp("incomplete scanout surface"));
        }
        Ok(())
    }

    /// The DMA context for this particular extent starts at the first pixel.
    pub fn image(&self, context: u32) -> crate::scanout::LinearImage {
        crate::scanout::LinearImage {
            context,
            offset: 0,
            allocation_bytes: self.extent.size,
            pitch_bytes: self.pitch_bytes,
        }
    }

    /// R535 C67E SET_OFFSET uses the absolute VRAM address in 256-byte units.
    /// Keep the context DMA descriptor bounded to this owned extent, but use
    /// the same absolute address convention as Nouveau's R535 display path.
    pub fn r535_absolute_image(&self, context: u32) -> crate::scanout::LinearImage {
        crate::scanout::LinearImage {
            context,
            offset: self.extent.addr,
            allocation_bytes: self.extent.size,
            pitch_bytes: self.pitch_bytes,
        }
    }
}

/// The retained range for one qualified headless copy batch.
/// Firmware ranges that can be derived from the native boot and R535 report.
/// Other inherited allocations still require separate evidence.
#[derive(Debug, PartialEq, Eq)]
pub struct FirmwareVramExclusions {
    pub ceiling: u64,
    pub bar1_root: Range,
}

impl FirmwareVramExclusions {
    pub fn from_reports(info: &StaticInfo, report: &Report) -> Result<Self, Error> {
        const PAGE: u64 = crate::copy_vm::PAGE_BYTES as u64;
        let firmware = report.layout.non_wpr_heap;
        let fb = info.fb_length;
        if report.chipset != 0x174 || !report.init_done || report.fb_size != fb
            || report.layout.fb_size != fb || firmware.addr == 0 || firmware.size == 0
            || !firmware.addr.checked_add(firmware.size).is_some_and(|end| end <= fb)
        {
            return Err(Error::Gsp("inconsistent GA104 firmware VRAM extent"));
        }

        let raw = report.vga_workspace_raw.filter(|&value| value != u32::MAX)
            .ok_or(Error::Gsp("unreadable VGA workspace reservation"))?;
        let mut ceiling = firmware.addr;
        // R535 dev_disp.h: valid bit 3 and base field 31:8, in 64 KiB units.
        // Nouveau normalizes a low raw address for WPR placement. Keep the
        // original address as a conservative ceiling for host allocations.
        if raw & 8 != 0 {
            let address = u64::from(raw & 0xffff_ff00) << 8;
            if address == 0 || address >= fb {
                return Err(Error::Gsp("VGA workspace base outside usable VRAM"));
            }
            ceiling = ceiling.min(address);
        }

        // Nouveau v6.13 r535_bar_bar1_init wraps precisely one local 4 KiB page.
        let bar1 = info.bar1_pde_base;
        if bar1 % PAGE != 0 || !bar1.checked_add(PAGE).is_some_and(|end| end <= fb) {
            return Err(Error::Gsp("invalid firmware BAR1 root extent"));
        }
        Ok(Self { ceiling, bar1_root: Range { addr: bar1, size: PAGE } })
    }
}

/// Local VRAM layout for the existing one-window diagnostic. These are
/// candidates that only exclude known firmware ranges.
#[derive(Debug, PartialEq, Eq)]
pub struct HdmiVramCandidate {
    pub instance: Range,
    pub scanout: Range,
    pub sync: Range,
}

/// Nouveau R535 places display RAMIN/RAMHT in local VRAM and uses VRAM for
/// the scanout and notifier DMA contexts. C67D/C67E pushbuffers are separate
/// and may live in coherent sysmem. This check makes no reservations and
/// cannot replace a verified inherited-allocation handoff.
pub fn hdmi_vram_candidate(
    info: &StaticInfo, firmware: &FirmwareVramExclusions, mode: crate::scanout::HdmiMode,
) -> Result<HdmiVramCandidate, Error> {
    let ceiling = firmware.ceiling.min(info.fb_length).min(1 << 37);
    let known = Some(core::slice::from_ref(&firmware.bar1_root));
    let timing = mode.timing();
    // Reuse the real placement rules in a temporary, local-only owner.
    let mut layout = DisplayVram::default();
    let instance = layout.reserve_instance(info, ceiling, known)?.extent();
    let scanout = layout.reserve_linear_scanout(info, ceiling, known, timing.hdisplay, timing.vdisplay)?.extent();
    let sync = layout.reserve_sync_page(info, ceiling, known)?.extent();
    Ok(HdmiVramCandidate { instance, scanout, sync })
}

#[derive(Debug, PartialEq, Eq)]
pub struct CopyVramPreflight {
    pub firmware_pool_candidate: Range,
    pub current_pramin_base: u64,
}

/// Check source-backed prerequisites on the original native GPU lease before
/// display allocation. The candidate only excludes known firmware ranges and
/// cannot authorize touching it without a complete inherited VRAM handoff.
pub fn observe_headless_copy_pool(
    mmio: &mut impl crate::Mmio, info: &StaticInfo, report: &Report,
    boot_framebuffers_disjoint: Option<bool>, heads: HeadModes, rm_fault_observed: bool,
) -> Result<CopyVramPreflight, Error> {
    check_headless_evidence(boot_framebuffers_disjoint, heads)?;
    if report.boot_fault_seen || report.unloaded_wpr2 || rm_fault_observed {
        return Err(Error::Gsp("unclean GSP/RM generation"));
    }
    let firmware = FirmwareVramExclusions::from_reports(info, report)?;
    let candidate = find_extent(
        info, firmware.ceiling.min(1 << 37), Some(core::slice::from_ref(&firmware.bar1_root)),
        core::iter::empty(), COPY_BATCH_BYTES, 4096,
    )?;
    let current_pramin_base = crate::pramin::observe_ga104_local_window(mmio, report.boot0, info.fb_length)?;
    Ok(CopyVramPreflight { firmware_pool_candidate: candidate, current_pramin_base })
}

fn check_headless_evidence(disjoint: Option<bool>, heads: HeadModes) -> Result<(), Error> {
    if disjoint != Some(true) {
        return Err(Error::Gsp("no complete disjoint boot framebuffer evidence"));
    }
    if heads.ip_version >> 16 != 0x0401 || heads.present == 0 || heads.present & !0xf != 0
        || heads.sleep != heads.present || heads.snooze != 0 || heads.awake != 0
    {
        return Err(Error::Gsp("no verified sleeping GA104 display heads"));
    }
    Ok(())
}

#[derive(Debug)]
pub struct CopyVramReservation {
    extent: Range,
}

/// One pinned GR context extent in the exclusive host VRAM allocator.
/// Dropping this receipt does not free the slot; `DisplayVram` retains it
/// until the entire GPU generation has been independently reset/retired.
#[derive(Debug)]
pub struct GrVramReservation {
    extent: Range,
    slot: usize,
}

impl GrVramReservation {
    #[cfg(test)]
    pub(crate) fn modeled(addr: u64, size: u64) -> Self {
        Self { extent: Range { addr, size }, slot: 0 }
    }

    pub fn extent(&self) -> Range { self.extent }
    pub fn slot(&self) -> usize { self.slot }
}

impl CopyVramReservation {
    #[cfg(test)]
    pub(crate) fn modeled(addr: u64, size: u64) -> Self {
        Self { extent: Range { addr, size } }
    }

    pub fn extent(&self) -> Range { self.extent }
}

/// Qualify the firmware partition for the boot-only host-copy allocator.
/// NVIDIA R535's FB region control defines reserved bytes as the amount a
/// host allocator must leave to RM. Nouveau R535 imports unreserved,
/// unprotected, ISO/compressed regions into its VRAM allocator. This
/// diagnostic requires a complete partition with one such host region and
/// fully reserved carveouts. The caller separately proves exclusive BOOT
/// custody and the absence of inherited scanout.
pub fn qualify_boot_copy_pool(info: &StaticInfo, report: &Report) -> Result<Range, Error> {
    const PAGE: u64 = crate::copy_vm::PAGE_BYTES as u64;
    let firmware = FirmwareVramExclusions::from_reports(info, report)?;
    let mut next = 0;
    let mut host = None;
    let mut bar1_reserved = false;
    let mut bar2_reserved = false;
    let bar2 = info.bar2_pde_base;
    if firmware.bar1_root.addr == 0 || bar2 == 0 || bar2 == firmware.bar1_root.addr
        || bar2 % PAGE != 0 || !bar2.checked_add(PAGE).is_some_and(|end| end <= info.fb_length)
    {
        return Err(Error::Gsp("invalid boot VRAM BAR roots"));
    }
    for region in info.regions() {
        let end = region.limit + 1; // StaticInfo rejects inclusive-end overflow.
        let size = end - region.base;
        if region.base != next || region.base % PAGE != 0 || end % PAGE != 0 || end > info.fb_length {
            return Err(Error::Gsp("incomplete boot VRAM partition"));
        }
        next = end;
        if region.display_heap_eligible() {
            if host.is_some() || region.base == 0 || size < COPY_BATCH_BYTES || end > firmware.ceiling {
                return Err(Error::Gsp("ambiguous boot VRAM host region"));
            }
            host = Some(Range { addr: region.base, size });
        } else {
            if region.reserved != size {
                return Err(Error::Gsp("incomplete boot VRAM carveout"));
            }
            bar1_reserved |= region.base <= firmware.bar1_root.addr && firmware.bar1_root.end() <= end;
            bar2_reserved |= region.base <= bar2 && bar2 + PAGE <= end;
        }
    }
    if next != info.fb_length || !bar1_reserved || !bar2_reserved {
        return Err(Error::Gsp("boot VRAM partition lacks reserved BAR roots"));
    }
    host.ok_or(Error::Gsp("missing boot VRAM host region"))
}

/// One host allocator lease for a fresh GA104/R535 GPU generation. The
/// reservation lives in `DisplayVram`, so dropping this borrow cannot free it.
pub struct HostVramEpoch<'a> {
    owner: &'a mut DisplayVram,
    info: &'a StaticInfo,
    firmware: FirmwareVramExclusions,
    inherited: &'a [Range],
}

impl<'a> HostVramEpoch<'a> {
    /// Establish the sole host allocator for this GPU generation.
    ///
    /// # Safety
    /// The caller must hold the exclusive, fresh GA104/R535 GPU lease, prove
    /// that no other host allocator can claim VRAM, and give every inherited
    /// live GPU-local allocation in `inherited`. Keep `owner` alive across
    /// failures until hardware teardown or reset is confirmed. Reestablish a
    /// new epoch only after that confirmation.
    pub unsafe fn establish(
        owner: &'a mut DisplayVram, info: &'a StaticInfo, report: &Report,
        boot_framebuffers_disjoint: Option<bool>, heads: HeadModes,
        inherited: &'a [Range],
    ) -> Result<Self, Error> {
        check_headless_evidence(boot_framebuffers_disjoint, heads)?;
        if report.boot_fault_seen || report.unloaded_wpr2 {
            return Err(Error::Gsp("unclean GSP/RM generation"));
        }
        let firmware = FirmwareVramExclusions::from_reports(info, report)?;
        for range in inherited {
            if range.size == 0 || range.addr.checked_add(range.size).is_none()
                || range.end() > info.fb_length {
                return Err(Error::Gsp("invalid inherited VRAM allocation"));
            }
        }
        Ok(Self { owner, info, firmware, inherited })
    }

    /// Pin eight contiguous 4 KiB pages. The slot remains occupied if this
    /// return value or the epoch borrow is dropped, including after an RPC
    /// failure. `DisplayVram` is the retained device owner.
    pub fn reserve_copy_batch(&mut self) -> Result<CopyVramReservation, Error> {
        let extent = self.owner.reserve_copy_extent(
            self.info, self.firmware.ceiling, Some(self.inherited),
            Some(self.firmware.bar1_root),
        )?;
        Ok(CopyVramReservation { extent })
    }

    /// Reserve a GR context allocation using the same exclusive allocator as
    /// CE and display. R535 KGR supplies the size and Nouveau's page/attribute
    /// rules supply alignment. The slot remains occupied on any later error.
    pub fn reserve_gr_context(&mut self, bytes: u64, alignment: u64)
        -> Result<GrVramReservation, Error>
    {
        self.owner.reserve_gr_context_extent(self.info, self.firmware.ceiling,
            Some(self.inherited), Some(self.firmware.bar1_root), bytes, alignment)
    }
}

/// Service-owned slot. A successful reservation stays occupied when callers
/// drop their borrow or a subsequent registration RPC fails.
#[derive(Debug, Default)]
pub struct DisplayVram {
    instance: Option<DisplayInstance>,
    copy_batch: Option<Range>,
    gr_context: [Option<Range>; GR_CONTEXT_SLOTS],
    scanout: Option<LinearScanout>,
    second_scanout: Option<LinearScanout>,
    sync: Option<crate::display_notifier::SyncPage>,
    crc: Option<crate::display_crc::CrcPage>,
    identity_luts: Option<Range>,
}

impl DisplayVram {
    pub fn instance(&self) -> Option<&DisplayInstance> { self.instance.as_ref() }

    pub(crate) fn instance_mut(&mut self) -> Option<&mut DisplayInstance> { self.instance.as_mut() }

    fn reservations(&self) -> [Option<Range>; 7 + GR_CONTEXT_SLOTS] {
        let mut all = [None; 7 + GR_CONTEXT_SLOTS];
        all[..7].copy_from_slice(&[self.instance().map(DisplayInstance::extent), self.copy_batch,
            self.scanout.as_ref().map(LinearScanout::extent),
            self.second_scanout.as_ref().map(LinearScanout::extent),
            self.sync.as_ref().map(|p| p.extent()),
            self.crc.as_ref().map(|p| p.extent()), self.identity_luts]);
        all[7..].copy_from_slice(&self.gr_context);
        all
    }

    fn reserve_gr_context_extent(&mut self, info: &StaticInfo, upper_bound: u64,
        live: Option<&[Range]>, firmware_bar1_root: Option<Range>, bytes: u64,
        alignment: u64) -> Result<GrVramReservation, Error>
    {
        if bytes == 0 || bytes > 1 << 30 || bytes % 4096 != 0 || alignment < 4096
            || alignment > 1 << 30 || !alignment.is_power_of_two()
        {
            return Err(Error::Gsp("invalid GR context allocation size/alignment"));
        }
        let slot = self.gr_context.iter().position(Option::is_none)
            .ok_or(Error::Gsp("GR context VRAM slots exhausted"))?;
        let limit = upper_bound.min(info.fb_length).min(1 << 37);
        let exclusions = self.reservations().into_iter().flatten().chain(firmware_bar1_root);
        let extent = find_extent(info, limit, live, exclusions, bytes, alignment)?;
        self.gr_context[slot] = Some(extent);
        Ok(GrVramReservation { extent, slot })
    }

    /// `firmware_start` is Report.layout.non_wpr_heap.addr, the exclusive upper
    /// bound. Supply all live scanout and other allocations as GPU-local ranges.
    /// None indicates missing ownership evidence. Some(&[]) asserts a verified
    /// empty inventory. A successful call is one-shot for this owner.
    pub fn reserve_instance(
        &mut self, info: &StaticInfo, firmware_start: u64, live: Option<&[Range]>,
    ) -> Result<&DisplayInstance, Error> {
        if self.instance.is_some() { return Err(Error::Gsp("display instance already reserved")); }
        let extent = find_extent(info, firmware_start, live, self.reservations().into_iter().flatten(), INSTANCE_SIZE, INSTANCE_SIZE)?;
        Ok(self.instance.insert(DisplayInstance {
            address: extent.addr, ramht_attempted: false, channels_reserved: false, tmds_attempted: false,
            registration: crate::display::CommonStage::Reserved,
        }))
    }

    /// Reserve an exact, source-observed placement for one diagnostic epoch.
    /// The address is accepted only inside a host-eligible GSP FB region and
    /// outside every known live/service allocation. This does not claim that
    /// the address is generally preferred or permanently available.
    pub fn reserve_instance_at(
        &mut self, info: &StaticInfo, firmware_start: u64,
        live: Option<&[Range]>, address: u64,
    ) -> Result<&DisplayInstance, Error> {
        let live = live.ok_or(Error::Gsp("unknown live VRAM allocations"))?;
        let end = address.checked_add(INSTANCE_SIZE)
            .ok_or(Error::Gsp("invalid exact display instance extent"))?;
        let limit = firmware_start.min(info.fb_length).min(1 << 37);
        if self.instance.is_some() || address % INSTANCE_SIZE != 0 || end > limit
            || !info.regions().iter().any(|r| r.display_heap_eligible()
                && address >= r.base && end - 1 <= r.limit)
            || live.iter().any(|r| r.size == 0 || r.addr.checked_add(r.size).is_none())
            || live.iter().copied().chain(self.reservations().into_iter().flatten())
                .any(|r| r.addr < end && address < r.end())
        {
            return Err(Error::Gsp("exact display instance placement unavailable"));
        }
        Ok(self.instance.insert(DisplayInstance {
            address, ramht_attempted: false, channels_reserved: false, tmds_attempted: false,
            registration: crate::display::CommonStage::Reserved,
        }))
    }

    /// Reserve eight contiguous 4 KiB pages in the same host heap as display.
    /// The owner keeps the complete batch occupied through any later failure.
    /// Supply the first firmware-owned byte and complete GPU-local inventory
    /// under the same serialized device owner as reserve_instance().
    pub fn reserve_copy_batch(
        &mut self, info: &StaticInfo, firmware_start: u64, live: Option<&[Range]>,
    ) -> Result<Range, Error> {
        self.reserve_copy_extent(info, firmware_start, live, None)
    }

    fn reserve_copy_extent(
        &mut self, info: &StaticInfo, upper_bound: u64, live: Option<&[Range]>,
        firmware_bar1_root: Option<Range>,
    ) -> Result<Range, Error> {
        if self.copy_batch.is_some() { return Err(Error::Gsp("copy batch already reserved")); }
        let limit = upper_bound.min(info.fb_length).min(1 << 37);
        let exclusions = self.reservations().into_iter().flatten().chain(firmware_bar1_root);
        let extent = find_extent(info, limit, live, exclusions, COPY_BATCH_BYTES, 4096)?;
        self.copy_batch = Some(extent);
        Ok(extent)
    }

    /// Reserve a batch from the host VRAM pool described by Nouveau's R535
    /// static FB region import and framebuffer allocator. The boot console
    /// proof and head snapshot qualify the headless path only.
    ///
    /// # Safety
    /// Use the sole host VRAM allocator for this GA104/R535 epoch. Correlate
    /// the kernel's complete boot framebuffer aperture proof, the RM info,
    /// and the head sample to the same lease. Keep display state stable and
    /// supply exact local ranges for any other inherited allocations. An
    /// empty list requires independent evidence that none exist. Retain the
    /// allocator and reservation through uncertain or incomplete teardown.
    pub unsafe fn reserve_headless_copy_batch(
        &mut self, info: &StaticInfo, report: &Report, boot_framebuffers_disjoint: Option<bool>,
        heads: HeadModes, inherited: &[Range],
    ) -> Result<CopyVramReservation, Error> {
        // Safety: this method inherits the same exclusive-lease contract.
        unsafe { HostVramEpoch::establish(self, info, report, boot_framebuffers_disjoint, heads, inherited)? }
            .reserve_copy_batch()
    }

    /// Reserve one linear XRGB8888 surface in the same VRAM heap as the
    /// instance and copy pages. The reservation stays with the device owner.
    pub fn reserve_linear_scanout(
        &mut self, info: &StaticInfo, firmware_start: u64, live: Option<&[Range]>, width: u16, height: u16,
    ) -> Result<&LinearScanout, Error> {
        if self.scanout.is_some() { return Err(Error::Gsp("linear scanout already reserved")); }
        if width == 0 || height == 0 { return Err(Error::Gsp("empty scanout dimensions")); }
        let pitch_bytes = (u32::from(width) * 4).next_multiple_of(64);
        let bytes = (u64::from(pitch_bytes) * u64::from(height)).next_multiple_of(INSTANCE_SIZE);
        let limit = firmware_start.min(info.fb_length).min(1 << 37);
        let extent = find_extent(info, limit, live, self.reservations().into_iter().flatten(), bytes, INSTANCE_SIZE)?;
        Ok(self.scanout.insert(LinearScanout { extent, pitch_bytes, width, height, content: ScanoutContent::Unstaged }))
    }

    /// Reserve one source-observed image address for a diagnostic epoch. The
    /// owned extent still contains only the selected scanout allocation.
    pub fn reserve_linear_scanout_at(
        &mut self, info: &StaticInfo, firmware_start: u64, live: Option<&[Range]>,
        width: u16, height: u16, address: u64,
    ) -> Result<&LinearScanout, Error> {
        let live = live.ok_or(Error::Gsp("unknown live VRAM allocations"))?;
        if self.scanout.is_some() || width == 0 || height == 0 {
            return Err(Error::Gsp("exact linear scanout unavailable"));
        }
        let pitch_bytes = (u32::from(width) * 4).next_multiple_of(64);
        let bytes = (u64::from(pitch_bytes) * u64::from(height)).next_multiple_of(INSTANCE_SIZE);
        let end = address.checked_add(bytes)
            .ok_or(Error::Gsp("invalid exact linear scanout extent"))?;
        let limit = firmware_start.min(info.fb_length).min(1 << 37);
        if address % INSTANCE_SIZE != 0 || end > limit
            || !info.regions().iter().any(|r| r.display_heap_eligible()
                && address >= r.base && end - 1 <= r.limit)
            || live.iter().any(|r| r.size == 0 || r.addr.checked_add(r.size).is_none())
            || live.iter().copied().chain(self.reservations().into_iter().flatten())
                .any(|r| r.addr < end && address < r.end())
        {
            return Err(Error::Gsp("exact linear scanout placement unavailable"));
        }
        Ok(self.scanout.insert(LinearScanout {
            extent: Range { addr: address, size: bytes }, pitch_bytes, width, height,
            content: ScanoutContent::Unstaged,
        }))
    }

    /// Reserve a second, disjoint image under the same retained GPU owner.
    /// The first image, sync page and all earlier reservations remain pinned.
    pub fn reserve_second_scanout_at(
        &mut self, info: &StaticInfo, firmware_start: u64, live: Option<&[Range]>,
        width: u16, height: u16, address: u64,
    ) -> Result<&LinearScanout, Error> {
        let live = live.ok_or(Error::Gsp("unknown live VRAM allocations"))?;
        if self.scanout.is_none() || self.second_scanout.is_some() || self.sync.is_none()
            || width == 0 || height == 0 {
            return Err(Error::Gsp("second linear scanout unavailable"));
        }
        let pitch_bytes = (u32::from(width) * 4).next_multiple_of(64);
        let bytes = (u64::from(pitch_bytes) * u64::from(height)).next_multiple_of(INSTANCE_SIZE);
        let end = address.checked_add(bytes)
            .ok_or(Error::Gsp("invalid second linear scanout extent"))?;
        let limit = firmware_start.min(info.fb_length).min(1 << 37);
        if address % INSTANCE_SIZE != 0 || end > limit
            || !info.regions().iter().any(|r| r.display_heap_eligible()
                && address >= r.base && end - 1 <= r.limit)
            || live.iter().any(|r| r.size == 0 || r.addr.checked_add(r.size).is_none())
            || live.iter().copied().chain(self.reservations().into_iter().flatten())
                .any(|r| r.addr < end && address < r.end())
        {
            return Err(Error::Gsp("second linear scanout placement unavailable"));
        }
        Ok(self.second_scanout.insert(LinearScanout {
            extent: Range { addr: address, size: bytes }, pitch_bytes, width, height,
            content: ScanoutContent::Unstaged,
        }))
    }

    /// Write and verify an opaque eight-bar ARGB test image, zeroing row and allocation
    /// padding. Call before binding the image or reserving display channels.
    ///
    /// # Safety
    /// Hold the exclusive GPU epoch and PRAMIN selector, verify the aperture
    /// targets local VRAM, and ensure no engine can access the surface. After
    /// an error, retain the owner and do not bind or publish the partial image.
    pub unsafe fn stage_scanout_test_pattern(
        &mut self, m: &mut impl crate::Mmio, scratch: &mut [u8; crate::copy_vm::PAGE_BYTES],
    ) -> Result<(), Error> {
        if self.instance.as_ref().is_some_and(|i| i.ramht_attempted || i.channels_reserved) {
            return Err(Error::Gsp("display scanout may already be bound"));
        }
        let surface = self.scanout.as_mut().ok_or(Error::Gsp("missing linear scanout reservation"))?;
        unsafe { Self::stage_test_pattern(surface, m, scratch, false) }
    }

    /// Stage a reversed opaque bar order into a second owned image before
    /// channel binding. The distinct colors identify an actual offset flip.
    ///
    /// # Safety
    /// The caller has the same exclusive ownership and unpublished-image
    /// guarantees as `stage_scanout_test_pattern`.
    pub unsafe fn stage_second_scanout_test_pattern(
        &mut self, m: &mut impl crate::Mmio, scratch: &mut [u8; crate::copy_vm::PAGE_BYTES],
    ) -> Result<(), Error> {
        if self.instance.as_ref().is_some_and(|i| i.ramht_attempted || i.channels_reserved) {
            return Err(Error::Gsp("second scanout may already be bound"));
        }
        let surface = self.second_scanout.as_mut()
            .ok_or(Error::Gsp("missing second scanout reservation"))?;
        unsafe { Self::stage_test_pattern(surface, m, scratch, true) }
    }

    pub fn staged_second_scanout_layout(&self) -> Option<(Range, u32, u16)> {
        let surface = self.second_scanout.as_ref()?;
        (surface.content == ScanoutContent::TestBars)
            .then_some((surface.extent, surface.pitch_bytes, surface.width))
    }

    pub fn require_complete_second_scanout(&self) -> Result<Range, Error> {
        let surface = self.second_scanout.as_ref()
            .ok_or(Error::Gsp("missing second scanout"))?;
        if !matches!(surface.content, ScanoutContent::TestBars | ScanoutContent::DesktopComplete { .. }) {
            return Err(Error::Gsp("second scanout incomplete before binding"));
        }
        Ok(surface.extent)
    }

    unsafe fn stage_test_pattern(
        surface: &mut LinearScanout, m: &mut impl crate::Mmio,
        scratch: &mut [u8; crate::copy_vm::PAGE_BYTES], reversed: bool,
    ) -> Result<(), Error> {
        use crate::{copy_vm::PAGE_BYTES, pramin};
        if surface.content != ScanoutContent::Unstaged {
            return Err(Error::Gsp("scanout test pattern already attempted"));
        }
        let extent = surface.extent;
        let page = PAGE_BYTES as u64;
        let width = u64::from(surface.width);
        let pitch = u64::from(surface.pitch_bytes);
        let visible = pitch * u64::from(surface.height);
        let end = extent.addr.checked_add(extent.size)
            .filter(|&end| end <= 1 << 37)
            .ok_or(Error::Gsp("scanout test pattern outside PRAMIN VRAM"))?;
        if width == 0 || visible == 0 || pitch < width * 4 || pitch % 64 != 0
            || visible > extent.size || extent.addr % page != 0 || extent.size % page != 0 {
            return Err(Error::Gsp("invalid scanout test pattern layout"));
        }

        surface.content = ScanoutContent::Incomplete;
        for offset in (0..extent.size).step_by(PAGE_BYTES) {
            scratch.fill(0);
            for (word_index, word) in scratch.chunks_exact_mut(4).enumerate() {
                let byte = offset + word_index as u64 * 4;
                if byte >= visible { break; }
                let x = (byte % pitch) / 4;
                if x < width {
                    let pixel = if reversed { second_bar_pixel(x, width) }
                                else { scanout_bar_pixel(x, width) };
                    word.copy_from_slice(&pixel.to_le_bytes());
                }
            }
            unsafe { pramin::stage_page(m, extent.addr..end, extent.addr + offset, scratch) }?;
        }
        surface.content = ScanoutContent::TestBars;
        Ok(())
    }

    /// Stage one ordered 1920x1080 XRGB desktop strip into an unpublished
    /// owned scanout. Convert every visible pixel to opaque A8R8G8B8, the
    /// C67E format used by the qualified ONN/R535 command stream. Exactly 32
    /// rows are required except for the final 24. Each strip starts and ends
    /// on a 4 KiB page boundary; no previous page is rewritten. A failed page
    /// leaves the surface unbindable and retained for GPU-epoch teardown.
    ///
    /// # Safety
    /// Hold the exclusive GPU epoch and PRAMIN selector, verify local VRAM,
    /// and ensure no display channel or other engine references this surface.
    /// The caller must copy the source from the PD1 handoff into PD53-owned
    /// CPU memory before calling, and retain that memory until this returns.
    pub unsafe fn stage_scanout_desktop_strip(
        &mut self, m: &mut impl crate::Mmio, scratch: &mut [u8; crate::copy_vm::PAGE_BYTES],
        generation: u64, first_row: u16, rows: u16, pixels: &[u32],
    ) -> Result<bool, Error> {
        if self.instance.as_ref().is_some_and(|i| i.ramht_attempted || i.channels_reserved) {
            return Err(Error::Gsp("desktop scanout already bound"));
        }
        let surface = self.scanout.as_mut().ok_or(Error::Gsp("missing linear scanout reservation"))?;
        unsafe { Self::stage_desktop_rows(surface, m, scratch, generation, first_row, rows, pixels) }
    }

    /// Fill the exclusively reserved B image once, while A is scanning. The
    /// first completed B surface and any failed write permanently end staging.
    /// # Safety
    /// Hold the same GPU epoch and PRAMIN ownership as initial staging. Only
    /// A has been submitted; B must remain unreachable from all submitted work.
    pub unsafe fn stage_unpublished_second_desktop_strip(
        &mut self, m: &mut impl crate::Mmio, scratch: &mut [u8; crate::copy_vm::PAGE_BYTES],
        generation: u64, first_row: u16, rows: u16, pixels: &[u32],
    ) -> Result<bool, Error> {
        if !self.instance.as_ref().is_some_and(|i| i.channels_reserved)
            || self.staged_desktop_layout().is_none() {
            return Err(Error::Gsp("second desktop requires retained first desktop and channels"));
        }
        let surface = self.second_scanout.as_mut().ok_or(Error::Gsp("missing second desktop reservation"))?;
        unsafe { Self::stage_desktop_rows(surface, m, scratch, generation, first_row, rows, pixels) }
    }

    /// Promote the completed second frame and make the retired frame available
    /// for a full overwrite. Both physical ranges stay allocated in this epoch.
    /// # Safety
    /// The caller observed the *new* frame's reset-and-armed C67E BEGUN
    /// notifier, drained GET and checked exceptions. No other engine may use
    /// the retired range, including through a different display channel.
    pub unsafe fn retire_desktop_front(&mut self, new_front: u64) -> Result<(), Error> {
        let (Some(front), Some(back)) = (&mut self.scanout, &mut self.second_scanout) else {
            return Err(Error::Gsp("desktop pair missing"));
        };
        if !matches!(front.content, ScanoutContent::DesktopComplete { .. })
            || !matches!(back.content, ScanoutContent::DesktopComplete { .. })
            || back.extent.addr != new_front || front.extent.addr == new_front {
            return Err(Error::Gsp("desktop retirement address mismatch"));
        }
        core::mem::swap(front, back);
        back.content = ScanoutContent::Unstaged;
        Ok(())
    }

    unsafe fn stage_desktop_rows(surface: &mut LinearScanout, m: &mut impl crate::Mmio,
        scratch: &mut [u8; crate::copy_vm::PAGE_BYTES], generation: u64,
        first_row: u16, rows: u16, pixels: &[u32]) -> Result<bool, Error> {
        use crate::{copy_vm::PAGE_BYTES, pramin};
        let (start, bytes, visible, end) = Self::desktop_row_range(surface, generation, first_row, rows, pixels)?;
        let extent = surface.extent;
        let end_row = first_row + rows;
        surface.content = ScanoutContent::Incomplete;
        for offset in (start..start + bytes).step_by(PAGE_BYTES) {
            for (index, word) in scratch.chunks_exact_mut(4).enumerate() {
                let source = ((offset - start) / 4) as usize + index;
                word.copy_from_slice(&(pixels[source] | 0xff00_0000).to_le_bytes());
            }
            unsafe { pramin::stage_page(m, extent.addr..end, extent.addr + offset, scratch) }?;
        }
        if end_row == 1080 {
            scratch.fill(0);
            for offset in (visible..extent.size).step_by(PAGE_BYTES) {
                unsafe { pramin::stage_page(m, extent.addr..end, extent.addr + offset, scratch) }?;
            }
            surface.content = ScanoutContent::DesktopComplete { generation };
            Ok(true)
        } else {
            surface.content = ScanoutContent::DesktopRows { generation, next_row: end_row };
            Ok(false)
        }
    }

    fn desktop_row_range(surface: &LinearScanout, generation: u64, first_row: u16, rows: u16,
        pixels: &[u32]) -> Result<(u64, u64, u64, u64), Error> {
        use crate::copy_vm::PAGE_BYTES;
        const WIDTH: u16 = 1920;
        const HEIGHT: u16 = 1080;
        // PRAMIN setup retained the validated 32-row writer while the CE2
        // desktop path can stage 64 rows per fenced upload.
        const PRAMIN_CHUNK: u16 = 32;
        const CE2_CHUNK: u16 = 64;
        let expected_row = match surface.content {
            ScanoutContent::Unstaged => 0,
            ScanoutContent::DesktopRows { generation: staged, next_row } if staged == generation => next_row,
            _ => return Err(Error::Gsp("desktop scanout staging unavailable")),
        };
        let end_row = first_row.checked_add(rows).ok_or(Error::Gsp("desktop strip row overflow"))?;
        if generation == 0 || surface.width != WIDTH || surface.height != HEIGHT
            || surface.pitch_bytes != u32::from(WIDTH) * 4
            || first_row != expected_row || rows == 0 || rows > CE2_CHUNK
            || end_row > HEIGHT
            || (end_row != HEIGHT && rows != PRAMIN_CHUNK && rows != CE2_CHUNK)
            || pixels.len() != usize::from(WIDTH) * usize::from(rows)
            || surface.extent.addr % PAGE_BYTES as u64 != 0
        {
            return Err(Error::Gsp("invalid desktop scanout strip"));
        }
        let start = u64::from(first_row) * u64::from(surface.pitch_bytes);
        let bytes = u64::from(rows) * u64::from(surface.pitch_bytes);
        let visible = u64::from(HEIGHT) * u64::from(surface.pitch_bytes);
        let extent = surface.extent;
        let end = extent.addr.checked_add(extent.size)
            .filter(|&end| end <= 1 << 37 && extent.size >= visible)
            .ok_or(Error::Gsp("desktop scanout outside owned VRAM"))?;
        if start % PAGE_BYTES as u64 != 0 || bytes % PAGE_BYTES as u64 != 0
            || end_row == HEIGHT && extent.size % PAGE_BYTES as u64 != 0
        {
            return Err(Error::Gsp("desktop scanout pages misaligned"));
        }
        Ok((start, bytes, visible, end))
    }

    /// Use only after both qualified full-frame uploads (including padding)
    /// and the current front's notifier. The channel can target only these
    /// two retained images. A partial DMA failure permanently poisons the back.
    /// # Safety
    /// Retain this display and CE2 epoch and exclude other writers. Set
    /// retained only for a strip proven identical in this retired extent.
    pub unsafe fn stage_retired_desktop_ce2(&mut self, uploader: &mut crate::copy_probe::desktop::Upload<'_>,
        io: &mut impl crate::Mmio, clock: &mut impl crate::Clock, verify: Option<&mut [u8; 4096]>, generation: u64,
        first_row: u16, rows: u16, pixels: &[u32], retained: bool) -> Result<bool, Error> {
        if self.staged_desktop_layout().is_none() || !self.instance.as_ref().is_some_and(|i| i.channels_reserved) {
            return Err(Error::Gsp("CE2 upload needs active desktop"));
        }
        let back = self.second_scanout.as_mut().ok_or(Error::Gsp("missing retired desktop"))?;
        let (start, _, _, _) = Self::desktop_row_range(back, generation, first_row, rows, pixels)?;
        back.content = ScanoutContent::Incomplete;
        if !retained || verify.is_some() {
            unsafe { uploader.write(io, clock, back.extent.addr, start, pixels) }?;
        }
        if let Some(page) = verify {
            for (index, chunk) in pixels.chunks_exact(1024).enumerate() {
                let address = back.extent.addr + start + index as u64 * 4096;
                unsafe { crate::pramin::read_page(io, back.extent.addr..back.extent.end(), address, page) }?;
                if page.chunks_exact(4).zip(chunk).any(|(word, pixel)|
                    word != (pixel | 0xff000000).to_le_bytes()) {
                    return Err(Error::Gsp("CE2 first desktop upload readback mismatch"));
                }
            }
        }
        let next_row = first_row + rows;
        back.content = if next_row == 1080 { ScanoutContent::DesktopComplete { generation } }
            else { ScanoutContent::DesktopRows { generation, next_row } };
        Ok(next_row == 1080)
    }

    /// Discard a clean partial generation before any display binding. A new
    /// generation may overwrite every page from row zero. A PRAMIN failure
    /// leaves `Incomplete` and cannot use this path; retain the allocation.
    pub fn discard_partial_desktop(&mut self) -> Result<(), Error> {
        if self.instance.as_ref().is_some_and(|i| i.ramht_attempted || i.channels_reserved) {
            return Err(Error::Gsp("desktop scanout already bound"));
        }
        let surface = self.scanout.as_mut().ok_or(Error::Gsp("missing linear scanout reservation"))?;
        if !matches!(surface.content, ScanoutContent::DesktopRows { .. }) {
            return Err(Error::Gsp("no discardable desktop generation"));
        }
        surface.content = ScanoutContent::Unstaged;
        Ok(())
    }

    pub fn sync_page(&self) -> Option<&crate::display_notifier::SyncPage> { self.sync.as_ref() }

    pub fn crc_page(&self) -> Option<&crate::display_crc::CrcPage> { self.crc.as_ref() }

    /// Allocate both read-only color tables under the exclusive display owner.
    /// Keep the range pinned on a partial PRAMIN write. Publish offsets only
    /// after all six pages pass readback, before RAMHT/channel publication.
    #[cfg(feature = "diag-r535-identity-luts")]
    pub(crate) unsafe fn stage_identity_luts(&mut self, info: &StaticInfo, limit: u64,
        live: Option<&[Range]>, m: &mut impl crate::Mmio,
        scratch: &mut [u8; crate::copy_vm::PAGE_BYTES]) -> Result<[u32; 2], Error> {
        use crate::{copy_vm::PAGE_BYTES, display_lut, pramin};
        if self.identity_luts.is_some() || !self.instance.as_ref()
            .is_some_and(|i| !i.ramht_attempted && !i.channels_reserved) {
            return Err(Error::Gsp("display LUT staging unavailable"));
        }
        let extent = find_extent(info, limit.min(info.fb_length).min(1 << 37), live,
            self.reservations().into_iter().flatten(), 2 * display_lut::RESERVE_BYTES as u64,
            PAGE_BYTES as u64)?;
        self.identity_luts = Some(extent);
        let bases = [extent.addr, extent.addr + display_lut::RESERVE_BYTES as u64];
        for (table, base) in [display_lut::Kind::WindowInput, display_lut::Kind::HeadOutput]
            .into_iter().zip(bases) {
            for page in 0..display_lut::RESERVE_BYTES / PAGE_BYTES {
                display_lut::fill_page(table, page, scratch)?;
                unsafe { pramin::stage_page(m, extent.addr..extent.end(),
                    base + (page * PAGE_BYTES) as u64, scratch) }?;
            }
        }
        Ok([display_lut::offset_word(bases[0])?, display_lut::offset_word(bases[1])?])
    }

    /// Keep a separate 64 KiB writable CRC notifier pinned through teardown.
    pub fn reserve_crc_page(&mut self, info: &StaticInfo, firmware_start: u64,
        live: Option<&[Range]>) -> Result<&crate::display_crc::CrcPage, Error> {
        if self.crc.is_some() { return Err(Error::Gsp("display CRC page already reserved")); }
        let limit = firmware_start.min(info.fb_length).min(1 << 37);
        let extent = find_extent(info, limit, live, self.reservations().into_iter().flatten(),
            crate::display_crc::NOTIFIER_BYTES as u64, 65_536)?;
        Ok(self.crc.insert(crate::display_crc::CrcPage::new(extent)))
    }

    /// Zero all sixteen pages before any channel can reference the notifier.
    /// A partial write leaves the retained allocation unusable for this epoch.
    /// # Safety
    /// Hold the exclusive PRAMIN selector and unpublished VRAM allocation.
    pub unsafe fn stage_crc_page(&mut self, m: &mut impl crate::Mmio,
        scratch: &mut [u8; crate::copy_vm::PAGE_BYTES]) -> Result<(), Error> {
        let crc = self.crc.as_mut().ok_or(Error::Gsp("missing CRC page"))?;
        if crc.attempted() { return Err(Error::Gsp("CRC page already staged")); }
        crc.mark_attempted();
        scratch.fill(0);
        let extent = crc.extent();
        for offset in (0..crate::display_crc::NOTIFIER_BYTES).step_by(crate::copy_vm::PAGE_BYTES) {
            unsafe { crate::pramin::stage_page(m, extent.addr..extent.end(),
                extent.addr + offset as u64, scratch) }?;
        }
        crc.mark_staged();
        Ok(())
    }

    /// The retained, fully staged test image. Used only for bounded readback;
    /// an incomplete or absent image is never exposed as scanout evidence.
    pub fn staged_scanout_layout(&self) -> Option<(Range, u32, u16)> {
        let surface = self.scanout.as_ref()?;
        (surface.content == ScanoutContent::TestBars)
            .then_some((surface.extent, surface.pitch_bytes, surface.width))
    }

    /// The complete, unpublished desktop surface. A partial generation can
    /// never be published by the display channel.
    pub fn staged_desktop_layout(&self) -> Option<(Range, u32, u16, u64)> {
        let surface = self.scanout.as_ref()?;
        let ScanoutContent::DesktopComplete { generation } = surface.content else { return None };
        Some((surface.extent, surface.pitch_bytes, surface.width, generation))
    }

    /// The initial HDMI preparation can bind only a fully staged, owned image.
    /// Other low-level binding tests intentionally exercise an unstaged image;
    /// they do not satisfy this display admission gate.
    pub fn require_complete_scanout(&self) -> Result<(), Error> {
        match self.scanout.as_ref().map(|surface| surface.content) {
            Some(ScanoutContent::TestBars | ScanoutContent::DesktopComplete { .. }) => Ok(()),
            _ => Err(Error::Gsp("HDMI scanout image incomplete before binding")),
        }
    }

    /// Keep the GPU-writable completion records in one dedicated VRAM page.
    pub fn reserve_sync_page(
        &mut self, info: &StaticInfo, firmware_start: u64, live: Option<&[Range]>,
    ) -> Result<&crate::display_notifier::SyncPage, Error> {
        if self.sync.is_some() { return Err(Error::Gsp("display sync page already reserved")); }
        let limit = firmware_start.min(info.fb_length).min(1 << 37);
        let extent = find_extent(info, limit, live, self.reservations().into_iter().flatten(), 4096, 4096)?;
        Ok(self.sync.insert(crate::display_notifier::SyncPage::new(extent)))
    }

    /// Initialize a fresh image binding and a writable sync binding on each
    /// channel. Hold the owner through every partial write or failed readback.
    ///
    /// # Safety
    /// Hold the exclusive GPU epoch and PRAMIN selector, own all three VRAM
    /// allocations, and verify no channel or firmware client uses this RAMHT.
    pub unsafe fn bind_scanout_and_sync(&mut self, m: &mut impl crate::Mmio,
        scratch: &mut [u8; crate::copy_vm::PAGE_BYTES], window: u8, image_handle: u32, sync_handle: u32,
    ) -> Result<crate::scanout::LinearImage, Error> {
        use crate::{display_ramht, rm};
        let surface = self.scanout.as_ref().ok_or(Error::Gsp("missing linear scanout reservation"))?;
        surface.require_bindable()?;
        let sync = self.sync.as_ref().ok_or(Error::Gsp("missing display sync reservation"))?;
        let bindings = display_ramht::fresh_bindings(window,image_handle,sync_handle,rm::CLIENT,
                                                     surface.extent(),sync.extent())?;
        unsafe { self.stage_ramht_bindings(m, scratch, &bindings) }?;
        Ok(self.scanout.as_ref().unwrap().image(image_handle))
    }

    /// Stage Nouveau R535's complete first-owner RAMHT layout on a fresh
    /// instance. This adds a global VRAM context to the core and every window
    /// while retaining the image context's owned scanout bounds.
    ///
    /// # Safety
    /// Same exclusive epoch, PRAMIN, VRAM ownership and no-live-channel
    /// requirements as `bind_scanout_and_sync`.
    pub unsafe fn bind_r535_scanout_and_sync(&mut self, m: &mut impl crate::Mmio,
        scratch: &mut [u8; crate::copy_vm::PAGE_BYTES], window: u8,
        image_handle: u32, sync_handle: u32, fb_bytes: u64,
    ) -> Result<crate::scanout::LinearImage, Error> {
        use crate::{display_ramht, rm};
        let surface = self.scanout.as_ref().ok_or(Error::Gsp("missing linear scanout reservation"))?;
        surface.require_bindable()?;
        let sync = self.sync.as_ref().ok_or(Error::Gsp("missing display sync reservation"))?;
        let bindings = display_ramht::fresh_r535_bindings(
            window, image_handle, sync_handle, rm::CLIENT,
            surface.extent(), sync.extent(), fb_bytes,
        )?;
        unsafe { self.stage_ramht_bindings(m, scratch, &bindings) }?;
        Ok(self.scanout.as_ref().unwrap().r535_absolute_image(image_handle))
    }

    /// Opt-in initial RAMHT installation with an owned CRC notifier context.
    /// # Safety
    /// The same exclusive epoch and unpublished instance conditions as the
    /// ordinary R535 binding apply. Keep all allocations pinned on failure.
    pub unsafe fn bind_r535_scanout_sync_crc(&mut self, m: &mut impl crate::Mmio,
        scratch: &mut [u8; crate::copy_vm::PAGE_BYTES], window: u8,
        image_handle: u32, sync_handle: u32, crc_handle: u32, fb_bytes: u64,
    ) -> Result<crate::scanout::LinearImage, Error> {
        use crate::{display_ramht, rm};
        let surface = self.scanout.as_ref().ok_or(Error::Gsp("missing linear scanout reservation"))?;
        surface.require_bindable()?;
        let sync = self.sync.as_ref().ok_or(Error::Gsp("missing display sync reservation"))?;
        let crc = self.crc.as_ref().ok_or(Error::Gsp("missing display CRC reservation"))?;
        if !crc.staged() { return Err(Error::Gsp("display CRC notifier not fully staged")); }
        let bindings = display_ramht::fresh_r535_bindings_with_crc(window, image_handle,
            sync_handle, crc_handle, rm::CLIENT, surface.extent(), sync.extent(),
            crc.extent(), fb_bytes)?;
        unsafe { self.stage_ramht_bindings(m, scratch, &bindings) }?;
        Ok(self.scanout.as_ref().unwrap().r535_absolute_image(image_handle))
    }

    unsafe fn stage_ramht_bindings(&mut self, m: &mut impl crate::Mmio,
        scratch: &mut [u8; crate::copy_vm::PAGE_BYTES],
        bindings: &[crate::display_ramht::Binding],
    ) -> Result<(), Error> {
        use crate::{copy_vm::PAGE_BYTES, display::CommonStage, display_ramht, pramin, wr32};
        if bindings.len() * 32 > PAGE_BYTES {
            return Err(Error::Gsp("display RAMHT descriptor page full"));
        }
        let instance = self.instance.as_mut().ok_or(Error::Gsp("missing display instance"))?;
        if instance.registration != CommonStage::Open || instance.ramht_attempted || instance.channels_reserved {
            return Err(Error::Gsp("display RAMHT is not available for initial binding"));
        }
        let base = instance.address();
        let owned = base..instance.extent().end();
        instance.ramht_attempted = true;
        scratch.fill(0);
        for (idx,b) in bindings.iter().enumerate() {
            for (word,value) in b.descriptor.iter().enumerate() { wr32(scratch,idx*32+word*4,*value); }
        }
        unsafe { pramin::stage_page(m,owned.clone(),base + display_ramht::TABLE_BYTES as u64,scratch) }?;
        for page in 0..display_ramht::TABLE_BYTES/PAGE_BYTES {
            scratch.fill(0);
            for b in bindings {
                let offset = b.slot*8;
                if offset / PAGE_BYTES == page {
                    wr32(scratch,offset%PAGE_BYTES,b.entry[0]);
                    wr32(scratch,offset%PAGE_BYTES+4,b.entry[1]);
                }
            }
            unsafe { pramin::stage_page(m,owned.clone(),base + (page*PAGE_BYTES) as u64,scratch) }?;
        }
        Ok(())
    }

    /// Install the first binding in the fresh instance RAMHT. The descriptor
    /// and empty portion of the table must be visible before the entry.
    ///
    /// # Safety
    /// Hold the exclusive GA104 display epoch, the VRAM allocations, and the
    /// CPU's PRAMIN selector for this operation. The registered instance must
    /// be unused by every display engine and firmware client. Keep the owner
    /// and both allocations pinned until verified teardown, even on error.
    pub unsafe fn bind_linear_scanout(
        &mut self, m: &mut impl crate::Mmio, scratch: &mut [u8; crate::copy_vm::PAGE_BYTES],
        window: u8, context: u32,
    ) -> Result<crate::scanout::LinearImage, Error> {
        use crate::{copy_vm::PAGE_BYTES, display::CommonStage, display_ramht, pramin, rm, wr32};
        static EMPTY_RAMHT: [[u32; 2]; display_ramht::SLOTS] = [[0; 2]; display_ramht::SLOTS];
        let surface = self.scanout.as_ref().ok_or(Error::Gsp("missing linear scanout reservation"))?;
        surface.require_bindable()?;
        let instance = self.instance.as_mut().ok_or(Error::Gsp("missing display instance"))?;
        if instance.registration != CommonStage::Open || instance.ramht_attempted || instance.channels_reserved {
            return Err(Error::Gsp("display RAMHT is not available for initial binding"));
        }
        let descriptor_offset = display_ramht::TABLE_BYTES;
        let extent = surface.extent();
        let binding = display_ramht::linear_window_binding(
            &EMPTY_RAMHT, window, context, rm::CLIENT, descriptor_offset as u32, extent, extent.end(),
        )?;
        let instance_extent = instance.extent();
        let owned = instance_extent.addr..instance_extent.end();
        instance.ramht_attempted = true;

        scratch.fill(0);
        for (index, word) in binding.descriptor.into_iter().enumerate() {
            wr32(scratch, index * 4, word);
        }
        unsafe { pramin::stage_page(m, owned.clone(), instance_extent.addr + descriptor_offset as u64, scratch) }?;
        scratch.fill(0);
        let entry_offset = binding.slot * 8;
        let entry_page = entry_offset / PAGE_BYTES;
        let other_page = 1 - entry_page;
        unsafe { pramin::stage_page(m, owned.clone(), instance_extent.addr + (other_page * PAGE_BYTES) as u64, scratch) }?;
        for (index, word) in binding.entry.into_iter().enumerate() {
            wr32(scratch, entry_offset % PAGE_BYTES + index * 4, word);
        }
        unsafe { pramin::stage_page(m, owned, instance_extent.addr + (entry_page * PAGE_BYTES) as u64, scratch) }?;
        Ok(surface.image(context))
    }
}

fn find_extent(info: &StaticInfo, limit: u64, live: Option<&[Range]>, exclusions: impl Iterator<Item = Range> + Clone,
               bytes: u64, alignment: u64) -> Result<Range, Error> {
    let live = live.ok_or(Error::Gsp("unknown live VRAM allocations"))?;
    for range in live {
        if range.size == 0 || range.addr.checked_add(range.size).is_none() {
            return Err(Error::Gsp("invalid live VRAM allocation"));
        }
    }

    for region in info.regions().iter().filter(|r| r.display_heap_eligible()) {
        let mut start = region.base;
        while let Some(addr) = start.checked_next_multiple_of(alignment) {
            let Some(end) = addr.checked_add(bytes) else { break };
            if end > limit || end - 1 > region.limit { break; }
            // Advance past every intersecting exclusion, regardless of input order.
            let blocked_until = live.iter().copied().chain(exclusions.clone())
                .filter(|r| r.addr < end && addr < r.end())
                .map(|range| range.end()).max();
            match blocked_until {
                Some(next) => start = next,
                None => return Ok(Range { addr, size: bytes }),
            }
        }
    }
    Err(Error::Gsp("no eligible VRAM extent"))
}

#[cfg(test)]
mod gr_context_tests {
    use super::*;
    extern crate std;
    use std::vec;

    #[test]
    fn desktop_ce2_accepts_64_row_strips_and_clipped_tail() {
        let mut image = LinearScanout {
            extent: Range { addr: 0x2200000, size: 0x7f0000 },
            pitch_bytes: 7680, width: 1920, height: 1080,
            content: ScanoutContent::Unstaged,
        };
        let full = vec![0xff12_3456; 1920 * 64];
        assert_eq!(DisplayVram::desktop_row_range(&image, 7, 0, 64, &full)
            .unwrap().0, 0);
        image.content = ScanoutContent::DesktopRows { generation: 7, next_row: 1024 };
        let tail = vec![0xff12_3456; 1920 * 56];
        assert_eq!(DisplayVram::desktop_row_range(&image, 7, 1024, 56, &tail)
            .unwrap().0, 1024 * 7680);
        assert!(DisplayVram::desktop_row_range(&image, 7, 1024, 63, &full[..1920 * 63]).is_err());
    }

    #[test]
    fn second_image_stages_reversed_opaque_bars() {
        use crate::{copy_vm::PAGE_BYTES, Mmio};
        struct Page { selector: u32, words: [u32; PAGE_BYTES / 4] }
        impl Mmio for Page {
            fn write(&mut self, register: u32, value: u32) {
                if register == 0x1700 { self.selector = value; }
                else { self.words[((register - 0x700000) as usize & 4095) / 4] = value; }
            }
            fn read(&mut self, register: u32) -> u32 {
                if register == 0x1700 { self.selector }
                else { self.words[((register - 0x700000) as usize & 4095) / 4] }
            }
        }
        let mut page = Page { selector: 0, words: [u32::MAX; PAGE_BYTES / 4] };
        let mut scratch = [0xff; PAGE_BYTES];
        let mut image = LinearScanout {
            extent: Range { addr: 0x2a0_0000, size: PAGE_BYTES as u64 },
            pitch_bytes: 64, width: 8, height: 1,
            content: ScanoutContent::Unstaged,
        };
        unsafe { DisplayVram::stage_test_pattern(&mut image, &mut page, &mut scratch, true) }.unwrap();
        assert_eq!(page.selector, 0);
        assert_eq!(image.content, ScanoutContent::TestBars);
        for (actual, expected) in page.words[..8].iter()
            .zip(SCANOUT_BARS_ARGB.iter().rev()) {
            assert_eq!(actual, expected);
        }
        assert!(page.words[8..].iter().all(|word| *word == 0));
    }

    #[test]
    fn desktop_strips_stage_opaque_pages_in_order_before_binding() {
        use crate::{copy_vm::PAGE_BYTES, Mmio};

        struct Aperture {
            selector: u32,
            page: u64,
            words: [u32; PAGE_BYTES / 4],
            pages: usize,
            first: Option<u32>,
            last: Option<u32>,
            padding_zero: bool,
            fault: Option<u64>,
        }
        impl Aperture {
            fn address(&self, register: u32) -> u64 {
                (u64::from(self.selector) << 16) + u64::from(register - 0x700000)
            }
        }
        impl Mmio for Aperture {
            fn write(&mut self, register: u32, word: u32) {
                if register == 0x1700 { self.selector = word; return; }
                let address = self.address(register);
                let page = address & !4095;
                if self.page != page {
                    self.page = page;
                    self.words.fill(0);
                    self.pages += 1;
                }
                self.words[(address as usize & 4095) / 4] = word;
                if address == 0x2090000 { self.first = Some(word); }
                if address == 0x2090000 + 1080 * 7680 - 4 { self.last = Some(word); }
                if address >= 0x2090000 + 1080 * 7680 && word != 0 { self.padding_zero = false; }
            }
            fn read(&mut self, register: u32) -> u32 {
                if register == 0x1700 { return self.selector; }
                let address = self.address(register);
                assert_eq!(address & !4095, self.page);
                self.words[(address as usize & 4095) / 4] ^ u32::from(self.fault == Some(address))
            }
        }
        let extent = Range { addr: 0x2090000, size: 0x7f0000 };
        let mut owner = DisplayVram::default();
        owner.scanout = Some(LinearScanout { extent, pitch_bytes: 7680,
            width: 1920, height: 1080, content: ScanoutContent::Unstaged });
        let mut aperture = Aperture { selector: 0x80, page: u64::MAX,
            words: [0; PAGE_BYTES / 4], pages: 0, first: None, last: None,
            padding_zero: true, fault: None };
        let mut scratch = [0; PAGE_BYTES];
        let pixels = vec![0x0012_3456; 1920 * 32];
        assert_eq!(unsafe { owner.stage_scanout_desktop_strip(&mut aperture, &mut scratch,
            7, 32, 32, &pixels) }, Err(Error::Gsp("invalid desktop scanout strip")));
        assert_eq!(aperture.pages, 0);
        assert_eq!(unsafe { owner.stage_scanout_desktop_strip(&mut aperture, &mut scratch,
            7, 0, 32, &pixels) }, Ok(false));
        assert_eq!(aperture.first, Some(0xff12_3456));
        assert_eq!(owner.staged_desktop_layout(), None);
        assert_eq!(owner.require_complete_scanout(),
            Err(Error::Gsp("HDMI scanout image incomplete before binding")));
        assert_eq!(owner.scanout.as_ref().unwrap().require_bindable(),
            Err(Error::Gsp("incomplete scanout surface")));
        assert_eq!(unsafe { owner.stage_scanout_desktop_strip(&mut aperture, &mut scratch,
            8, 32, 32, &pixels) }, Err(Error::Gsp("desktop scanout staging unavailable")));
        for row in (32..1056).step_by(32) {
            assert_eq!(unsafe { owner.stage_scanout_desktop_strip(&mut aperture, &mut scratch,
                7, row, 32, &pixels) }, Ok(false));
        }
        let final_pixels = vec![0x0000_0000; 1920 * 24];
        assert_eq!(unsafe { owner.stage_scanout_desktop_strip(&mut aperture, &mut scratch,
            7, 1056, 24, &final_pixels) }, Ok(true));
        assert_eq!(owner.staged_desktop_layout(), Some((extent, 7680, 1920, 7)));
        assert_eq!(owner.require_complete_scanout(), Ok(()));
        assert_eq!(owner.scanout.as_ref().unwrap().require_bindable(), Ok(()));
        assert_eq!(aperture.last, Some(0xff00_0000));
        assert!(aperture.padding_zero);
        assert_eq!(aperture.selector, 0x80);
        assert_eq!(aperture.pages, extent.size as usize / PAGE_BYTES);
        let mut restarted = DisplayVram::default();
        restarted.scanout = Some(LinearScanout { extent, pitch_bytes: 7680,
            width: 1920, height: 1080, content: ScanoutContent::DesktopRows { generation: 3, next_row: 32 } });
        assert_eq!(restarted.discard_partial_desktop(), Ok(()));
        assert_eq!(unsafe { restarted.stage_scanout_desktop_strip(&mut aperture, &mut scratch,
            8, 0, 32, &pixels) }, Ok(false));
        assert_eq!(unsafe { owner.stage_scanout_desktop_strip(&mut aperture, &mut scratch,
            7, 0, 32, &pixels) }, Err(Error::Gsp("desktop scanout staging unavailable")));

        let second = Range { addr: 0x4200000, size: 0x7f0000 };
        owner.second_scanout = Some(LinearScanout { extent: second, pitch_bytes: 7680,
            width: 1920, height: 1080, content: ScanoutContent::Unstaged });
        assert!(unsafe { owner.stage_unpublished_second_desktop_strip(&mut aperture,
            &mut scratch, 7, 0, 32, &pixels) }.is_err());
        owner.instance = Some(DisplayInstance { address: 0x2080000, ramht_attempted: true,
            channels_reserved: true, tmds_attempted: true, registration: crate::display::CommonStage::Open });
        assert!(unsafe { owner.stage_scanout_desktop_strip(&mut aperture, &mut scratch,
            7, 0, 32, &pixels) }.is_err());
        assert!(owner.require_complete_second_scanout().is_err());
        for row in (0..1080).step_by(32) {
            let rows = (1080 - row).min(32);
            assert_eq!(unsafe { owner.stage_unpublished_second_desktop_strip(&mut aperture, &mut scratch,
                7, row, rows, &pixels[..usize::from(rows)*1920]) }, Ok(row + rows == 1080));
            assert!((second.addr..second.end()).contains(&aperture.page));
        }
        assert_eq!(owner.require_complete_second_scanout(), Ok(second));
        let written = aperture.pages;
        assert!(unsafe { owner.stage_unpublished_second_desktop_strip(&mut aperture,
            &mut scratch, 7, 0, 32, &pixels) }.is_err());
        assert_eq!(aperture.pages, written);
        assert_eq!(owner.staged_desktop_layout(), Some((extent, 7680, 1920, 7)));

        assert!(unsafe { owner.retire_desktop_front(extent.addr) }.is_err());
        assert_eq!(owner.require_complete_second_scanout(), Ok(second));
        unsafe { owner.retire_desktop_front(second.addr) }.unwrap();
        assert_eq!(owner.staged_desktop_layout(), Some((second, 7680, 1920, 7)));
        assert!(unsafe { owner.retire_desktop_front(second.addr) }.is_err());
        aperture.fault = Some(extent.addr);
        assert!(unsafe { owner.stage_unpublished_second_desktop_strip(&mut aperture,
            &mut scratch, 8, 0, 32, &pixels) }.is_err());
        assert_eq!(owner.scanout.as_ref().unwrap().extent, second);
        assert_eq!(owner.second_scanout.as_ref().unwrap().extent, extent);
        assert!(owner.require_complete_second_scanout().is_err());
        assert!(unsafe { owner.retire_desktop_front(extent.addr) }.is_err());

        let mut failed = DisplayVram::default();
        failed.scanout = Some(LinearScanout { extent, pitch_bytes: 7680,
            width: 1920, height: 1080, content: ScanoutContent::Unstaged });
        aperture.fault = Some(extent.addr);
        assert_eq!(unsafe { failed.stage_scanout_desktop_strip(&mut aperture, &mut scratch,
            9, 0, 32, &pixels) }, Err(Error::Gsp("PRAMIN page readback mismatch")));
        assert_eq!(failed.staged_desktop_layout(), None);
        assert_eq!(failed.scanout.as_ref().unwrap().require_bindable(),
            Err(Error::Gsp("incomplete scanout surface")));
        assert_eq!(failed.discard_partial_desktop(),
            Err(Error::Gsp("no discardable desktop generation")));
    }

    #[test]
    fn argb_scanout_bars_are_distinct_and_opaque() {
        let expected = [
            0xffff_ffff, 0xffff_ff00, 0xff00_ffff, 0xff00_ff00,
            0xffff_00ff, 0xffff_0000, 0xff00_00ff, 0xff00_0000,
        ];
        for (bar, color) in expected.into_iter().enumerate() {
            let center = (2 * bar + 1) as u64 * 1920 / 16;
            let actual = scanout_bar_pixel(center, 1920);
            assert_eq!(actual, color, "bar {bar}");
            assert_eq!(actual >> 24, 0xff, "bar {bar} lost alpha");
        }
        assert_eq!(scanout_bar_pixel(1919, 1920), 0xff00_0000);
    }

    #[test]
    fn post_commit_layout_requires_complete_owned_image() {
        let mut owner = DisplayVram::default();
        assert_eq!(owner.staged_scanout_layout(), None);
        let extent = Range { addr: 0x200000, size: 0x800000 };
        owner.scanout = Some(LinearScanout { extent, pitch_bytes: 7680,
            width: 1920, height: 1080, content: ScanoutContent::Incomplete });
        assert_eq!(owner.staged_scanout_layout(), None);
        owner.scanout.as_mut().unwrap().content = ScanoutContent::TestBars;
        assert_eq!(owner.staged_scanout_layout(), Some((extent, 7680, 1920)));
    }

    fn host_region() -> StaticInfo {
        let mut raw = [0u8; crate::rm::STATIC_INFO_SIZE];
        raw[840..844].copy_from_slice(&1u32.to_le_bytes());
        raw[848..856].copy_from_slice(&0x0010_0000u64.to_le_bytes());
        raw[856..864].copy_from_slice(&0x003f_ffffu64.to_le_bytes());
        raw[848 + 28] = 1; // compressed
        raw[848 + 29] = 1; // ISO
        raw[1752..1760].copy_from_slice(&0x0040_0000u64.to_le_bytes());
        StaticInfo::parse(&raw).unwrap()
    }

    #[cfg(feature = "diag-r535-identity-luts")]
    #[test]
    fn identity_lut_readback_gates_offsets_and_pins_both_tables() {
        use crate::{copy_vm::PAGE_BYTES, Mmio};
        struct Aperture {
            selector: u32,
            words: [u32; PAGE_BYTES / 4],
            fail: bool,
            writes: usize,
            hashes: [u64; 2],
        }
        impl Mmio for Aperture {
            fn write(&mut self, reg: u32, word: u32) {
                if reg == 0x1700 { self.selector = word; return; }
                let addr = (self.selector << 16) + reg - 0x700000;
                assert_eq!(addr as usize, 0x122000 + self.writes * 4);
                self.words[(addr as usize & 0xfff) / 4] = word;
                let table = self.writes * 4 / crate::display_lut::RESERVE_BYTES;
                for byte in word.to_le_bytes() {
                    self.hashes[table] = (self.hashes[table] ^ u64::from(byte)).wrapping_mul(0x100000001b3);
                }
                self.writes += 1;
            }
            fn read(&mut self, reg: u32) -> u32 {
                if reg == 0x1700 { return self.selector; }
                let addr = (self.selector << 16) + reg - 0x700000;
                let word = self.words[(addr as usize & 0xfff) / 4];
                word ^ u32::from(self.fail && addr == 0x126000)
            }
        }
        let info = host_region();
        let inherited = [Range { addr: 0x110000, size: 0x12000 }];
        let live = Some(inherited.as_slice());
        for fail in [true, false] {
            let mut owner = DisplayVram::default();
            owner.reserve_instance(&info, info.fb_length, live).unwrap();
            let mut m = Aperture { selector: 0x12, words: [0; PAGE_BYTES / 4], fail, writes: 0,
                hashes: [0xcbf29ce484222325; 2] };
            let mut page = [0; PAGE_BYTES];
            let result = unsafe { owner.stage_identity_luts(&info, info.fb_length, live, &mut m, &mut page) };
            if fail {
                assert_eq!(result, Err(Error::Gsp("PRAMIN page readback mismatch")));
            } else {
                assert_eq!(result, Ok([0x1220, 0x1250]));
                assert_eq!(m.writes, 6 * PAGE_BYTES / 4);
                // Independent FNV-1a over Python struct.pack("<eeeH", i/1024,
                // i/1024, i/1024, 0) or "<HHHH" with i*64, including zero padding.
                assert_eq!(m.hashes, [0x9f648b2dfeda0d38u64, 0x9a434d8217784f58u64]);
            }
            assert_eq!(m.selector, 0x12);
            assert!(unsafe { owner.stage_identity_luts(&info, info.fb_length, live, &mut m, &mut page) }.is_err());
            assert_eq!(owner.reserve_copy_batch(&info, info.fb_length, live).unwrap().addr, 0x128000);
        }
    }

    #[test]
    fn exact_display_instance_requires_owned_eligible_placement() {
        let info = host_region();
        let mut owner = DisplayVram::default();
        assert!(owner.reserve_instance_at(&info, info.fb_length, None, 0x3f0000).is_err());
        assert!(owner.reserve_instance_at(&info, info.fb_length, Some(&[]), 0x3f1000).is_err());
        assert!(owner.reserve_instance_at(&info, info.fb_length, Some(&[]), 0x400000).is_err());
        assert!(owner.reserve_instance_at(&info, info.fb_length, Some(&[]), u64::MAX - 0xffff).is_err());
        assert!(owner.reserve_instance_at(&info, info.fb_length,
            Some(&[Range { addr: 0x3f0000, size: 0x10000 }]), 0x3f0000).is_err());
        assert_eq!(owner.reserve_instance_at(&info, info.fb_length, Some(&[]), 0x3f0000)
            .unwrap().extent(), Range { addr: 0x3f0000, size: 0x10000 });
        assert!(owner.reserve_instance_at(&info, info.fb_length, Some(&[]), 0x3e0000).is_err());
    }

    #[test]
    fn high_instance_keeps_scanout_and_sync_at_v231_extents() {
        let mut raw = [0u8; crate::rm::STATIC_INFO_SIZE];
        raw[840..844].copy_from_slice(&1u32.to_le_bytes());
        raw[848..856].copy_from_slice(&0x208_0000u64.to_le_bytes());
        raw[856..864].copy_from_slice(&0x1f28d_ffffu64.to_le_bytes());
        raw[848 + 28] = 1;
        raw[848 + 29] = 1;
        raw[1752..1760].copy_from_slice(&0x2_0000_0000u64.to_le_bytes());
        let info = StaticInfo::parse(&raw).unwrap();
        let low_guard = [Range { addr: 0x208_0000, size: 0x1_0000 }];
        let mut owner = DisplayVram::default();
        assert_eq!(owner.reserve_instance_at(&info, info.fb_length, Some(&low_guard),
            0x1_f262_0000).unwrap().extent(),
            Range { addr: 0x1_f262_0000, size: 0x1_0000 });
        assert_eq!(owner.reserve_linear_scanout(&info, info.fb_length, Some(&low_guard),
            1920, 1080).unwrap().extent(),
            Range { addr: 0x209_0000, size: 0x7f_0000 });
        assert_eq!(owner.reserve_sync_page(&info, info.fb_length, Some(&low_guard))
            .unwrap().extent(), Range { addr: 0x288_0000, size: 0x1000 });

        let mut oracle_owner = DisplayVram::default();
        oracle_owner.reserve_instance_at(&info, info.fb_length, Some(&low_guard),
            0x1_f262_0000).unwrap();
        assert!(oracle_owner.reserve_linear_scanout_at(&info, info.fb_length, None,
            1920, 1080, 0x220_0000).is_err());
        assert!(oracle_owner.reserve_linear_scanout_at(&info, info.fb_length, Some(&low_guard),
            1920, 1080, 0x208_0000).is_err());
        assert!(oracle_owner.reserve_linear_scanout_at(&info, info.fb_length,
            Some(&[Range { addr: 0x220_0000, size: 0x1000 }]),
            1920, 1080, 0x220_0000).is_err());
        assert!(oracle_owner.reserve_linear_scanout_at(&info, info.fb_length,
            Some(&low_guard), 1920, 1080, 0x1_f5a0_0000).is_err());
        assert_eq!(oracle_owner.reserve_linear_scanout_at(&info, info.fb_length,
            Some(&low_guard), 1920, 1080, 0x220_0000).unwrap().extent(),
            Range { addr: 0x220_0000, size: 0x7f_0000 });
        assert_eq!(oracle_owner.reserve_sync_page(&info, info.fb_length, Some(&low_guard))
            .unwrap().extent(), Range { addr: 0x209_0000, size: 0x1000 });
        assert!(oracle_owner.reserve_second_scanout_at(&info, info.fb_length, None,
            1920, 1080, 0x2a0_0000).is_err());
        assert!(oracle_owner.reserve_second_scanout_at(&info, info.fb_length, Some(&low_guard),
            1920, 1080, 0x220_0000).is_err());
        assert_eq!(oracle_owner.reserve_second_scanout_at(&info, info.fb_length,
            Some(&low_guard), 1920, 1080, 0x2a0_0000).unwrap().extent(),
            Range { addr: 0x2a0_0000, size: 0x7f_0000 });
        assert_eq!(oracle_owner.require_complete_second_scanout(),
            Err(Error::Gsp("second scanout incomplete before binding")));
        assert_eq!(oracle_owner.staged_second_scanout_layout(), None);
        assert!(oracle_owner.reserve_linear_scanout_at(&info, info.fb_length,
            Some(&low_guard), 1920, 1080, 0x2a0_0000).is_err());

        let mut lg_owner = DisplayVram::default();
        lg_owner.reserve_instance_at(&info, info.fb_length, Some(&low_guard),
            0x1_f262_0000).unwrap();
        lg_owner.reserve_linear_scanout_at(&info, info.fb_length, Some(&low_guard),
            1920, 1080, 0x220_0000).unwrap();
        assert_eq!(lg_owner.reserve_sync_page(&info, info.fb_length, Some(&low_guard))
            .unwrap().extent(), Range { addr: 0x209_0000, size: 0x1000 });
        assert_eq!(lg_owner.reserve_second_scanout_at(&info, info.fb_length,
            Some(&low_guard), 1920, 1080, 0x420_0000).unwrap().extent(),
            Range { addr: 0x420_0000, size: 0x7f_0000 });
    }

    #[test]
    fn gr_reservations_remain_occupied_across_other_allocator_uses() {
        let info = host_region();
        let mut owner = DisplayVram::default();
        let first = owner.reserve_gr_context_extent(&info, info.fb_length,
            Some(&[]), None, 0x2000, 0x1000).unwrap();
        assert_eq!(first.extent(), Range { addr: 0x100000, size: 0x2000 });
        drop(first); // receipt drop cannot release the VRAM slot
        let second = owner.reserve_gr_context_extent(&info, info.fb_length,
            Some(&[]), None, 0x2000, 0x2000).unwrap();
        assert_eq!(second.extent(), Range { addr: 0x102000, size: 0x2000 });
        let copy = owner.reserve_copy_batch(&info, info.fb_length, Some(&[])).unwrap();
        assert_eq!(copy.addr, 0x104000);
        assert!(owner.reserve_gr_context_extent(&info, info.fb_length,
            Some(&[]), None, 0, 0x1000).is_err());
    }

    #[test]
    fn modeled_golden_contexts_fit_x17_reported_host_vram_region() {
        // x17 R535 host region from the v104/v110 static FB receipts, used
        // with the nine v154 KGR buffer sizes. This tests physical placement,
        // not inherited-allocation custody or a real GPU reservation.
        let mut raw = [0u8; crate::rm::STATIC_INFO_SIZE];
        raw[840..844].copy_from_slice(&1u32.to_le_bytes());
        raw[848..856].copy_from_slice(&0x0208_0000u64.to_le_bytes());
        raw[856..864].copy_from_slice(&0x1f28d_ffffu64.to_le_bytes());
        raw[848 + 28] = 1;
        raw[848 + 29] = 1;
        raw[1752..1760].copy_from_slice(&0x2_0000_0000u64.to_le_bytes());
        let info = StaticInfo::parse(&raw).unwrap();
        let mut kgr = [0u8; crate::gr_context::QUERY_BYTES];
        for (source, bytes) in [
            (0x00usize, 995_328u32), (0x0d, 131_072), (0x10, 20_480),
            (0x11, 12_288), (0x13, 8_720_896), (0x14, 524_288),
            (0x17, 65_536), (0x18, 524_288),
        ] {
            kgr[source * 8..source * 8 + 4].copy_from_slice(&bytes.to_le_bytes());
        }
        let plan = crate::gr_golden::GoldenPlan::from_kgr(
            crate::gr_context::parse(&kgr, 0).unwrap()).unwrap();
        let mut owner = DisplayVram::default();
        let mut placed = [Range::default(); crate::gr_context::CONTEXT_COUNT];
        for (index, slot) in plan.slots.iter().enumerate() {
            let reservation = owner.reserve_gr_context_extent(&info, 0x1f28e_0000,
                Some(&[]), None, slot.reserve_bytes, slot.alignment).unwrap();
            placed[index] = reservation.extent();
            assert_eq!(placed[index].addr % slot.alignment, 0);
            assert!(placed[index].end() <= 0x1f28e_0000);
        }
        assert_eq!(placed[4].addr % (16 * 1024 * 1024), 0);
        for (index, a) in placed.iter().enumerate() {
            assert!(placed.iter().skip(index + 1).all(|b|
                a.end() <= b.addr || b.end() <= a.addr));
        }
        let golden_channel = owner.reserve_gr_context_extent(&info, 0x1f28e_0000,
            Some(&[]), None, 0x12000, 4096).unwrap();
        assert!(placed.iter().all(|r| r.end() <= golden_channel.extent().addr
            || golden_channel.extent().end() <= r.addr));
    }
}
