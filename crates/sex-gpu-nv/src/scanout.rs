// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Offline GA104 C67D/C67E method planning for one unscaled, linear XRGB8888
//! window at CTA VIC 16 or 4. No channel submission, link changes, or memory access.
use sex_kms::{edid::Edid, mode::{cta_vic, Mode}};
use crate::Error;

/// A channel method byte offset and its data dword, not BAR0 MMIO.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Method(pub u32, pub u32);

impl Method {
    /// NVC37B DMA incrementing packet, one dword of method data.
    pub fn packet(self) -> [u32; 2] { [(1 << 18) | self.0, self.1] }
}

/// The caller supplies an already bound linear DMA context and the extent of
/// its scanout allocation, measured from the context origin.
#[derive(Clone, Copy, Debug)]
pub struct LinearImage {
    pub context: u32,
    pub offset: u64,
    pub allocation_bytes: u64,
    pub pitch_bytes: u32,
}

/// Progressive 16:9 RGB 8-bpc modes supported by the HDMI commit path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdmiMode {
    P1080p60 = 16,
    P720p60 = 4,
}

impl HdmiMode {
    pub fn timing(self) -> Mode { cta_vic(self as u8).unwrap() }

    fn advertised(self, edid: &Edid) -> bool {
        let timing = self.timing();
        edid.digital && edid.modes.iter().any(|mode| mode.same_timing(&timing))
    }

    fn fits_tmds(self, edid: &Edid) -> bool {
        // For RGB 8 bpc the TMDS character rate equals the pixel clock.
        edid.max_tmds_clock_khz.is_none_or(|max| self.timing().clock_khz <= max)
    }
}

/// Prefer 1080p60, then try 720p60 if the sink advertises it and can carry it.
/// Select before allocating and drawing the unscaled framebuffer.
pub fn select_hdmi_mode(edid: &Edid) -> Result<HdmiMode, Error> {
    [HdmiMode::P1080p60, HdmiMode::P720p60].into_iter()
        .find(|mode| mode.advertised(edid) && mode.fits_tmds(edid))
        .ok_or(Error::Gsp("digital monitor has no supported HDMI scanout mode"))
}

/// The owner update is committed independently and must complete before the
/// interlocked window/core updates. A live commit also arranges notifier
/// completion, color/composition state, and the HDMI output.
#[derive(Debug)]
pub struct ScanoutPlan {
    pub(crate) window: u8,
    head: u8,
    mode: HdmiMode,
    pub owner_update: [Method; 4],
    pub core_setup: [Method; 14],
    pub window_setup: [Method; 17],
    pub window_update: [Method; 3],
    pub core_update: [Method; 3],
}

/// C67D/C67E PUT values in dwords from the beginning of each DMA page.
/// A live commit must arrange output and completion notifications first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanoutPuts {
    pub core_init: u32,
    pub owner_update: u32,
    pub window_update: u32,
    pub core_update: u32,
}

/// Nouveau's C57D core initialization before its first owner update.
pub(crate) fn notified_core_init(handle: u32) -> Result<[Method; 25], Error> {
    let mut initial = [Method(0, 0); 25];
    initial[0] = crate::display_notifier::core_context(handle)?;
    for i in 0..8 {
        let at = 1 + i * 3;
        let offset = (i as u32) * 0x80;
        initial[at] = Method(0x1004 + offset, 0x0f);
        initial[at + 1] = Method(0x1008 + offset, 0);
        initial[at + 2] = Method(0x1010 + offset, 0x0011_7fff);
    }
    Ok(initial)
}

// Keep explicit producer packet boundaries. Several adjacent writes (for
// example HEAD_SET_RASTER_VERT_BLANK2 and HEAD_SET_CONTROL_OUTPUT_RESOURCE)
// have their own headers in the capture.
#[derive(Clone, Copy)]
enum CorePacking {
    Single,
    Init,
    Head,
    Owner,
}

impl CorePacking {
    fn packets(self, mut methods: &[Method]) -> impl Iterator<Item = &[Method]> {
        core::iter::from_fn(move || {
            let offset = methods.first()?.0;
            let count = match self {
                Self::Init if offset >= 0x1004 && offset & 0x7f == 4 => 2,
                Self::Head if offset & 0x3ff == 0x64 => 4,
                Self::Owner if offset == 0x0218 => 2,
                _ => 1,
            };
            let (packet, remaining) = methods.split_at(count);
            methods = remaining;
            debug_assert!(packet.windows(2).all(|pair| pair[0].0 + 4 == pair[1].0));
            Some(packet)
        })
    }

    fn bytes(self, methods: &[Method]) -> usize {
        self.packets(methods).map(|packet| (1 + packet.len()) * 4).sum()
    }

    fn write(self, out: &mut [u8], methods: &[Method]) {
        let mut offset = 0;
        for packet in self.packets(methods) {
            crate::wr32(out, offset, ((packet.len() as u32) << 18) | packet[0].0);
            offset += 4;
            for method in packet {
                crate::wr32(out, offset, method.1);
                offset += 4;
            }
        }
    }
}

impl ScanoutPlan {
    pub fn mode(&self) -> HdmiMode { self.mode }

    /// Stage little-endian method words for the two channels together.
    /// Check both capacities before writing either page.
    pub fn encode(&self, core: &mut [u8], window: &mut [u8]) -> Result<ScanoutPuts, Error> {
        self.encode_route(core, window, &[], None)
    }

    /// Include the confirmed HDMI route on the head this scanout targets.
    pub fn encode_hdmi(&self, core: &mut [u8], window: &mut [u8], route: &crate::display::ConfiguredHdmi)
        -> Result<ScanoutPuts, Error> {
        self.check_hdmi_route(route)?;
        self.encode_route(core, window, &route.core, None)
    }

    /// Include methods for a sync handle already bound on both channels. The
    /// caller resets the core record before each kick and waits for owner
    /// completion before exposing either of the interlocked packets.
    pub fn encode_notified_hdmi(
        &self, core: &mut [u8], window: &mut [u8], route: &crate::display::ConfiguredHdmi, sync: u32,
    ) -> Result<ScanoutPuts, Error> {
        self.check_hdmi_route(route)?;
        self.encode_route(core, window, &route.core, Some(sync))
    }

    fn check_hdmi_route(&self, route: &crate::display::ConfiguredHdmi) -> Result<(), Error> {
        if self.head != route.head { return Err(Error::Gsp("HDMI route is on a different head")); }
        if self.mode != route.mode { return Err(Error::Gsp("HDMI route has a different scanout mode")); }
        Ok(())
    }

    fn encode_route(&self, core: &mut [u8], window: &mut [u8], route: &[Method], sync: Option<u32>)
        -> Result<ScanoutPuts, Error> {
        use crate::display_notifier as notifier;
        const METHOD_BYTES: usize = 8;
        let notified = sync.is_some();
        let packed = notified && cfg!(feature = "diag-r535-owner-packing");
        let (init_packing, head_packing, owner_packing) = if packed {
            (CorePacking::Init, CorePacking::Head, CorePacking::Owner)
        } else {
            (CorePacking::Single, CorePacking::Single, CorePacking::Single)
        };
        let notified_init;
        let notified_owner;
        let window_arm;
        let notified_core;
        let (init, owner, arm_window, update_core): (&[Method], &[Method], &[Method], &[Method]) = if let Some(handle) = sync {
            let [arm, cursor, windows, update, disarm] = notifier::core_update(0);
            // Match Nouveau corec57d_init before assigning the first owner.
            // Every window needs its format and usage bounds in the core
            // stream, including windows we do not yet scan out from.
            notified_init = notified_core_init(handle)?;
            // corec37d_wndw_owner assigns all eight windows in one update,
            // including the windows outside this first visible scanout.
            let mut assignments = [Method(0, 0); 13];
            for i in 0..8 {
                assignments[i] = Method(0x1000 + (i as u32) * 0x80, (i / 2) as u32);
            }
            assignments[8..13].copy_from_slice(&[arm, cursor, windows, update, disarm]);
            notified_owner = assignments;
            window_arm = notifier::window_arm(handle, self.window, false)?;
            notified_core = notifier::core_update(1 << self.window);
            (&notified_init, &notified_owner, &window_arm, &notified_core)
        } else {
            (&[], &self.owner_update, &[], &self.core_update)
        };
        // Keep the existing NOP padding for the baseline. The exact-cursor
        // comparison publishes the two packed ONN ranges without padding.
        let align_put = |bytes: usize| (bytes + 15) & !15;
        let exact_cursor = packed && cfg!(feature = "diag-r535-owner-exact-cursor");
        let first_put = |bytes| if exact_cursor { bytes } else { align_put(bytes) };
        let init_bytes = init_packing.bytes(init);
        let core_init = first_put(init_bytes);
        // The initial notified commit programs the output route and head
        // timing before the separate window-owner UPDATE, as Nouveau does.
        let head_bytes = if notified { route.len() * METHOD_BYTES + head_packing.bytes(&self.core_setup) } else { 0 };
        let owner_start = core_init + head_bytes;
        let owner_bytes = owner_packing.bytes(owner);
        let owner_data_end = owner_start + owner_bytes;
        let owner_update = first_put(owner_data_end);
        let route_start = if notified { core_init } else { owner_update };
        let route_end = route_start + route.len() * METHOD_BYTES;
        let core_setup = route_end + head_packing.bytes(&self.core_setup);
        let window_setup = self.window_setup.len() * METHOD_BYTES;
        let window_armed = window_setup + arm_window.len() * METHOD_BYTES;
        let core_data_end = if notified { owner_update } else { core_setup } + update_core.len() * METHOD_BYTES;
        let window_data_end = window_armed + self.window_update.len() * METHOD_BYTES;
        let core_update = align_put(core_data_end);
        let window_update = align_put(window_data_end);
        for (need, have) in [(core_update, core.len()), (window_update, window.len())] {
            if have < need { return Err(Error::BufferTooSmall { need, have }); }
        }
        let write = |out: &mut [u8], methods: &[Method]| CorePacking::Single.write(out, methods);
        init_packing.write(core, init);
        core[init_bytes..core_init].fill(0);
        write(&mut core[route_start..], route);
        head_packing.write(&mut core[route_end..], &self.core_setup);
        owner_packing.write(&mut core[owner_start..], owner);
        core[owner_data_end..owner_update].fill(0);
        write(&mut core[if notified { owner_update } else { core_setup }..], update_core);
        core[core_data_end..core_update].fill(0);
        write(window, &self.window_setup);
        write(&mut window[window_setup..], arm_window);
        write(&mut window[window_armed..], &self.window_update);
        window[window_data_end..window_update].fill(0);
        Ok(ScanoutPuts { core_init: (core_init / 4) as u32, owner_update: (owner_update / 4) as u32, window_update: (window_update / 4) as u32,
                         core_update: (core_update / 4) as u32 })
    }
}

fn pair(x: u16, y: u16) -> u32 { u32::from(x) | (u32::from(y) << 16) }

pub fn plan_1080p60(edid: &Edid, head: u8, window: u8, present_heads: u8, present_windows: u32,
    image: LinearImage) -> Result<ScanoutPlan, Error>
{
    let mode = HdmiMode::P1080p60;
    if !mode.advertised(edid) {
        return Err(Error::Gsp("digital monitor does not advertise 1080p60"));
    }
    if !mode.fits_tmds(edid) {
        return Err(Error::Gsp("1080p60 exceeds sink TMDS clock limit"));
    }
    plan_mode(mode, head, window, present_heads, present_windows, image)
}

/// Build the unscaled packet for the highest-priority supported HDMI mode.
pub fn plan_hdmi(edid: &Edid, head: u8, window: u8, present_heads: u8, present_windows: u32,
    image: LinearImage) -> Result<ScanoutPlan, Error>
{
    plan_mode(select_hdmi_mode(edid)?, head, window, present_heads, present_windows, image)
}

pub(crate) fn validate_head_window(head: u8, window: u8, present_heads: u8, present_windows: u32)
    -> Result<(), Error>
{
    if window >= 8 || window / 2 != head || present_heads & (1 << head) == 0
        || present_windows & (1 << window) == 0 {
        return Err(Error::Gsp("GA104 window/head assignment unavailable"));
    }
    Ok(())
}

fn plan_mode(mode: HdmiMode, head: u8, window: u8, present_heads: u8, present_windows: u32,
    image: LinearImage) -> Result<ScanoutPlan, Error>
{
    let timing = mode.timing();
    validate_head_window(head, window, present_heads, present_windows)?;
    let pitch = image.pitch_bytes;
    if image.context == 0 || pitch < u32::from(timing.hdisplay) * 4 || pitch % 64 != 0
        || pitch / 64 > 0x1fff || image.offset % 256 != 0 || image.offset >> 8 > u32::MAX as u64 {
        return Err(Error::Gsp("invalid GA104 linear surface"));
    }
    let footprint = u64::from(pitch) * u64::from(timing.vdisplay);
    if image.allocation_bytes < footprint || image.offset + footprint > 1u64 << 40
        || image.offset.checked_add(image.allocation_bytes).is_none() {
        return Err(Error::Gsp("scanout allocation too short or overflowing"));
    }
    let head_offset = u32::from(head) * 0x400;
    let window_offset = u32::from(window) * 0x80;
    let h = |method, data| Method(method + head_offset, data);
    let size = pair(timing.hdisplay, timing.vdisplay);
    let blank_x = timing.htotal - timing.hsync_start - 1;
    let blank_y = timing.vtotal - timing.vsync_start - 1;
    let win_mask = 1 << window;
    let clock_hz = timing.clock_khz * 1000;
    Ok(ScanoutPlan {
        window,
        head,
        mode,
        owner_update: [
            // Nouveau completes the ownership update with no window interlock.
            Method(0x1000 + window_offset, u32::from(head)),
            Method(0x0218, 0), Method(0x021c, 0), Method(0x0200, 1),
        ],
        core_setup: [
            // Linux's first-owner C67D push stages the 1:1 viewport before
            // raster timing, then sets dither and RGB procamp before output.
            h(0x204c, size), h(0x2058, size),
            h(0x2064, pair(timing.htotal, timing.vtotal)),
            h(0x2068, pair(timing.hsync_end - timing.hsync_start - 1, timing.vsync_end - timing.vsync_start - 1)),
            h(0x206c, pair(blank_x, blank_y)),
            h(0x2070, pair(blank_x + timing.hdisplay, blank_y + timing.vdisplay)),
            h(0x2074, 1), h(0x2008, 0), // progressive, no second field
            h(0x200c, clock_hz), h(0x2028, clock_hz),
            h(0x2030, 0x1114), // head usage bounds as in headc57d_mode
            h(0x2018, 0x10), // dither disabled, 8-bit target
            h(0x2000, 0), // RGB, VESA dynamic range
            h(0x2004, (0x3f << 26) | (4 << 4)), // no external packet window, RGB 8 bpc, +H/+V
        ],
        window_setup: [
            Method(0x0308, 1), // non-tearing, one refresh
            Method(0x0224, size), Method(0x0228, 0), Method(0x022c, 0xe6), // X8R8G8B8
            Method(0x0230, pitch / 64), Method(0x0240, image.context),
            Method(0x0260, (image.offset >> 8) as u32),
            Method(0x0290, 0), Method(0x0298, size), Method(0x02a4, size),
            // Nouveau's C67E calls wndwc37e_blend_set. One plane has
            // normalized zpos 0, K1=255, and no per-pixel blending.
            Method(0x02ec, 0xff0), // depth 255, color key disabled
            Method(0x02f0, 0xff), // K1=255, K2=0
            Method(0x02f4, 0x4422), // source K1, destination 1-K1
            Method(0x02f8, 0xffff0000), Method(0x02fc, 0xffff0000),
            Method(0x0300, 0xffff0000), Method(0x0304, 0xffff0000),
        ],
        window_update: [Method(0x0370, 1), Method(0x0374, win_mask), Method(0x0200, 1)],
        core_update: [Method(0x0218, 0), Method(0x021c, win_mask), Method(0x0200, 1)],
    })
}

#[cfg(all(test, feature = "diag-r535-owner-packing"))]
mod tests {
    use super::*;

    #[test]
    fn r535_onn_first_owner_matches_captured_payloads() {
        // ONN boot 45f15f81-2bfe-48dd-9d4d-8e54b9a4db63, C67D startup
        // payloads 0..42 and 42..96 from lg_to_onn_display_comparison.json
        // in oracle commit 6dde264. The DMA alignment bytes are local NOPs.
        let init = include_bytes!("../tests/fixtures/r535_onn_core_init.bin");
        let owner = include_bytes!("../tests/fixtures/r535_onn_first_owner.bin");
        let mode = HdmiMode::P1080p60;
        let route = crate::display::ConfiguredHdmi {
            head: 0,
            display: 0x1000,
            mode,
            core: [Method(0x2020, 0x1000), Method(0x0300, 0x0101)],
        };
        let plan = plan_mode(mode, 0, 0, 0xf, 0xff, LinearImage {
            context: 1, offset: 0, allocation_bytes: 1920 * 1080 * 4, pitch_bytes: 1920 * 4,
        }).unwrap();
        let mut core = [0xff; 512];
        let mut window = [0xff; 256];
        let (init_put, owner_put, final_put) = if cfg!(feature = "diag-r535-owner-exact-cursor") {
            (42, 96, 108)
        } else {
            (44, 100, 112)
        };
        let needed = final_put * 4;
        assert_eq!(plan.encode_notified_hdmi(&mut core[..needed - 1], &mut window, &route, 0xf0000000),
            Err(Error::BufferTooSmall { need: needed, have: needed - 1 }));
        assert_eq!(core, [0xff; 512]);
        assert_eq!(window, [0xff; 256]);
        assert_eq!(plan.encode_notified_hdmi(&mut core, &mut window, &route, 0xf0000000),
            Ok(ScanoutPuts { core_init: init_put as u32, owner_update: owner_put as u32,
                window_update: 44, core_update: final_put as u32 }));
        let owner_start = init_put * 4;
        let owner_end = owner_start + owner.len();
        assert_eq!(&core[..init.len()], init);
        assert!(core[init.len()..owner_start].iter().all(|word| *word == 0));
        assert_eq!(&core[owner_start..owner_end], owner);
        assert!(core[owner_end..owner_put * 4].iter().all(|word| *word == 0));
        assert_eq!(&core[needed..], &[0xff; 512][needed..]);

    }
}
