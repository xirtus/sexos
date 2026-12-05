// SPDX-License-Identifier: GPL-3.0-only
//! Sound: the Bell service drives a virtio sound card, when BOOT leased it one.
//! The device protocol is the `virtio-drivers` crate (MIT); this file supplies its
//! two platform halves from SexOS capabilities: a transport over the one BAR view
//! BOOT leased, and DMA memory from the service's own DMA pool. Notes play from a
//! short queue, fed a period at a time while the service waits for messages.
use core::ptr::NonNull;
use sex_pdx::{memory_region as m, pci_command as c, virtio as v};
use virtio_drivers::device::sound::{PcmFeatures, PcmFormat, PcmRate, VirtIOSound};
use virtio_drivers::transport::{DeviceStatus, DeviceType, InterruptStatus, Transport};
use virtio_drivers::{BufferDirection, Error, Hal, PhysAddr};

// ── Heap ──────────────────────────────────────────────────────────────
// The driver keeps its tables and in-flight periods in `alloc` collections.
const HEAP_BYTES: usize = 192 * 1024;
#[repr(align(4096))]
struct HeapBytes(#[allow(dead_code)] [u8; HEAP_BYTES]);
static mut HEAP: HeapBytes = HeapBytes([0; HEAP_BYTES]);
#[global_allocator]
static ALLOCATOR: linked_list_allocator::LockedHeap = linked_list_allocator::LockedHeap::empty();

// ── DMA pool ──────────────────────────────────────────────────────────
// Byte granules over the BOOT pool. Queues take whole aligned pages; shared
// buffers bounce through granules and are copied back for device writes.
const GRANULE: usize = 256;
const GRANULES: usize = v::DMA_BYTES as usize / GRANULE;
const PAGE_GRANULES: usize = 4096 / GRANULE;
struct Pool { va: usize, pa: u64, used: [u64; GRANULES / 64] }
static mut POOL: Pool = Pool { va: 0, pa: 0, used: [0; GRANULES / 64] };

fn pool() -> &'static mut Pool { unsafe { &mut *core::ptr::addr_of_mut!(POOL) } }
impl Pool {
    fn taken(&self, i: usize) -> bool { self.used[i / 64] & 1 << (i % 64) != 0 }
    fn mark(&mut self, start: usize, count: usize, on: bool) {
        for i in start..start + count {
            if on { self.used[i / 64] |= 1 << (i % 64) } else { self.used[i / 64] &= !(1 << (i % 64)) }
        }
    }
    fn take(&mut self, bytes: usize, align: usize) -> Option<usize> {
        let count = bytes.div_ceil(GRANULE).max(1);
        let mut start = 0;
        while start + count <= GRANULES {
            match (start..start + count).find(|&i| self.taken(i)) {
                Some(busy) => start = (busy + 1).next_multiple_of(align),
                None => { self.mark(start, count, true); return Some(start); }
            }
        }
        None
    }
    fn give(&mut self, pa: u64, bytes: usize) {
        let start = (pa - self.pa) as usize / GRANULE;
        self.mark(start, bytes.div_ceil(GRANULE).max(1), false);
    }
    fn at(&self, granule: usize) -> (u64, usize) { (self.pa + (granule * GRANULE) as u64, self.va + granule * GRANULE) }
    fn virt(&self, pa: u64) -> usize {
        assert!(pa >= self.pa && pa < self.pa + v::DMA_BYTES, "SOUND_DMA_OUTSIDE_POOL");
        self.va + (pa - self.pa) as usize
    }
}

pub struct PoolHal;
unsafe impl Hal for PoolHal {
    fn dma_alloc(pages: usize, _: BufferDirection) -> (PhysAddr, NonNull<u8>) {
        let granule = pool().take(pages * 4096, PAGE_GRANULES).expect("SOUND_DMA_EXHAUSTED");
        let (pa, va) = pool().at(granule);
        unsafe { core::ptr::write_bytes(va as *mut u8, 0, pages * 4096) };
        (pa, NonNull::new(va as *mut u8).unwrap())
    }
    unsafe fn dma_dealloc(pa: PhysAddr, _: NonNull<u8>, pages: usize) -> i32 { pool().give(pa, pages * 4096); 0 }
    unsafe fn mmio_phys_to_virt(_: PhysAddr, _: usize) -> NonNull<u8> {
        // Only the PCI transport asks; this service's transport never names an address.
        panic!("SOUND_NO_PHYSICAL_MMIO")
    }
    unsafe fn share(buffer: NonNull<[u8]>, direction: BufferDirection) -> PhysAddr {
        let bytes = buffer.len();
        let granule = pool().take(bytes, 1).expect("SOUND_DMA_EXHAUSTED");
        let (pa, va) = pool().at(granule);
        if direction != BufferDirection::DeviceToDriver {
            unsafe { core::ptr::copy_nonoverlapping(buffer.as_ptr() as *const u8, va as *mut u8, bytes) };
        }
        pa
    }
    unsafe fn unshare(pa: PhysAddr, buffer: NonNull<[u8]>, direction: BufferDirection) {
        let bytes = buffer.len();
        if direction != BufferDirection::DriverToDevice {
            unsafe { core::ptr::copy_nonoverlapping(pool().virt(pa) as *const u8, buffer.as_ptr() as *mut u8, bytes) };
        }
        pool().give(pa, bytes);
    }
}

// ── Transport over the leased BAR view ────────────────────────────────
// virtio_pci_common_cfg field offsets (virtio 1.x, 4.1.4.3).
const DEVICE_FEATURE_SELECT: u32 = 0x00;
const DEVICE_FEATURE: u32 = 0x04;
const DRIVER_FEATURE_SELECT: u32 = 0x08;
const DRIVER_FEATURE: u32 = 0x0c;
const DEVICE_STATUS: u32 = 0x14;
const CONFIG_GENERATION: u32 = 0x15;
const QUEUE_SELECT: u32 = 0x16;
const QUEUE_SIZE: u32 = 0x18;
const QUEUE_ENABLE: u32 = 0x1c;
const QUEUE_NOTIFY_OFF: u32 = 0x1e;
const QUEUE_DESC: u32 = 0x20;
const QUEUE_DRIVER: u32 = 0x28;
const QUEUE_DEVICE: u32 = 0x30;

pub struct LeaseTransport { base: usize, layout: v::Layout, kind: DeviceType }
impl LeaseTransport {
    fn at<T>(&self, window: v::Window, offset: u32) -> *mut T {
        assert!(offset as usize + size_of::<T>() <= window.length as usize, "SOUND_MMIO_OUTSIDE_WINDOW");
        (self.base + window.offset as usize + offset as usize) as *mut T
    }
    fn read<T: Copy>(&self, offset: u32) -> T { unsafe { self.at::<T>(self.layout.common, offset).read_volatile() } }
    fn write<T>(&mut self, offset: u32, value: T) { unsafe { self.at::<T>(self.layout.common, offset).write_volatile(value) } }
}
impl Transport for LeaseTransport {
    fn device_type(&self) -> DeviceType { self.kind }
    fn read_device_features(&mut self) -> u64 {
        self.write(DEVICE_FEATURE_SELECT, 0u32);
        let low: u32 = self.read(DEVICE_FEATURE);
        self.write(DEVICE_FEATURE_SELECT, 1u32);
        let high: u32 = self.read(DEVICE_FEATURE);
        low as u64 | (high as u64) << 32
    }
    fn write_driver_features(&mut self, features: u64) {
        self.write(DRIVER_FEATURE_SELECT, 0u32);
        self.write(DRIVER_FEATURE, features as u32);
        self.write(DRIVER_FEATURE_SELECT, 1u32);
        self.write(DRIVER_FEATURE, (features >> 32) as u32);
    }
    fn max_queue_size(&mut self, queue: u16) -> u32 {
        self.write(QUEUE_SELECT, queue);
        self.read::<u16>(QUEUE_SIZE) as u32
    }
    fn notify(&mut self, queue: u16) {
        self.write(QUEUE_SELECT, queue);
        let off: u16 = self.read(QUEUE_NOTIFY_OFF);
        let at = off as u32 * self.layout.notify_multiplier;
        unsafe { self.at::<u16>(self.layout.notify, at).write_volatile(queue) }
    }
    fn get_status(&self) -> DeviceStatus { DeviceStatus::from_bits_truncate(self.read::<u8>(DEVICE_STATUS) as u32) }
    fn set_status(&mut self, status: DeviceStatus) { self.write(DEVICE_STATUS, status.bits() as u8) }
    fn set_guest_page_size(&mut self, _: u32) {}
    fn requires_legacy_layout(&self) -> bool { false }
    fn queue_set(&mut self, queue: u16, size: u32, descriptors: PhysAddr, driver: PhysAddr, device: PhysAddr) {
        self.write(QUEUE_SELECT, queue);
        self.write(QUEUE_SIZE, size as u16);
        self.write(QUEUE_DESC, descriptors);
        self.write(QUEUE_DRIVER, driver);
        self.write(QUEUE_DEVICE, device);
        self.write(QUEUE_ENABLE, 1u16);
    }
    fn queue_unset(&mut self, _: u16) {}
    fn queue_used(&mut self, queue: u16) -> bool {
        self.write(QUEUE_SELECT, queue);
        self.read::<u16>(QUEUE_ENABLE) == 1
    }
    fn ack_interrupt(&mut self) -> InterruptStatus {
        InterruptStatus::from_bits_retain(unsafe { self.at::<u8>(self.layout.isr, 0).read_volatile() } as u32)
    }
    fn read_config_generation(&self) -> u32 { self.read::<u8>(CONFIG_GENERATION) as u32 }
    fn read_config_space<T: zerocopy::FromBytes + zerocopy::IntoBytes>(&self, offset: usize) -> Result<T, Error> {
        if offset % align_of::<T>() != 0 || align_of::<T>() > 4 { return Err(Error::InvalidParam) }
        if offset + size_of::<T>() > self.layout.device.length as usize { return Err(Error::ConfigSpaceTooSmall) }
        Ok(unsafe { self.at::<T>(self.layout.device, offset as u32).read_volatile() })
    }
    fn write_config_space<T: zerocopy::IntoBytes + zerocopy::Immutable>(&mut self, offset: usize, value: T) -> Result<(), Error> {
        if offset % align_of::<T>() != 0 || align_of::<T>() > 4 { return Err(Error::InvalidParam) }
        if offset + size_of::<T>() > self.layout.device.length as usize { return Err(Error::ConfigSpaceTooSmall) }
        unsafe { self.at::<T>(self.layout.device, offset as u32).write_volatile(value) };
        Ok(())
    }
}

// ── Notes ─────────────────────────────────────────────────────────────
pub const RATE: u32 = 48_000;
const CHANNELS: u8 = 2;
const FRAME_BYTES: usize = 4; // S16 stereo
/// 8 KiB = 2048 frames ≈ 43 ms. Two descriptors each, so 16 fit the 32-entry ring.
const PERIOD_BYTES: usize = 8192;
const IN_FLIGHT: usize = 12;
/// Periods kept queued while open streams have nothing to give.
const MIN_AHEAD: usize = 3;
const NOTES: usize = 16;
pub const MAX_MS: u64 = 5000;
const PERIOD_FRAMES: usize = PERIOD_BYTES / FRAME_BYTES;
/// One stream per program row: the sound ring BOOT shares with that row.
const STREAMS: usize = 16;
use sex_pdx::sound_ring as ring;
use sex_pdx::sound_mixer as mixer;

/// The person's settings: master volume and mute, and each row's volume and mute.
/// `mic`: rows whose program the person let hear the microphone, until it ends.
/// `input`: the microphone the person chose (`mixer::INPUT_*`, `INPUT_AUTO` for Bell's pick).
struct Mixer { master: u8, muted: bool, mic_volume: u8, mic_muted: bool, rows: [u8; STREAMS], rows_muted: [bool; STREAMS], mic: [bool; STREAMS], input: u8 }
static mut MIXER: Mixer = Mixer { master: 100, muted: false, mic_volume: 100, mic_muted: false, rows: [100; STREAMS], rows_muted: [false; STREAMS], mic: [false; STREAMS], input: mixer::INPUT_AUTO };
fn settings() -> &'static mut Mixer { unsafe { &mut *core::ptr::addr_of_mut!(MIXER) } }

/// For media keys: which PD each row's program is while it has played since it
/// started (0 when it has not), and the row that most recently started playing.
static mut PLAYED: [u32; STREAMS] = [0; STREAMS];
static mut LAST_PLAYED: Option<usize> = None;
fn played() -> &'static mut [u32; STREAMS] { unsafe { &mut *core::ptr::addr_of_mut!(PLAYED) } }
fn last_played() -> &'static mut Option<usize> { unsafe { &mut *core::ptr::addr_of_mut!(LAST_PLAYED) } }

/// Master gain in 1/65536, 0 while muted. A headset doing AVRCP absolute volume
/// applies the master volume itself (Cufflinks mirrors it there): full scale for it.
fn master_gain() -> u32 {
    let m = settings();
    if m.muted { 0 } else if bt_ring().is_some_and(|b| b.headset_volume()) { 65536 } else { mixer::master_gain(m.master) }
}

#[derive(Clone, Copy)]
/// A program's stream; `frac` is where between two of its frames the next output
/// falls when it is not at 48 kHz (1/65536 of a frame).
/// `start`: the tick the stream (re)opened, until its first take; 0 after.
struct Stream { ring: ring::Ring, active: bool, pd: u32, frac: u32, start: u64 }

/// A stream that has just opened waits this long (ms) for a whole period before
/// Bell plays what part it has: a program's first write is often a fraction of a
/// period, and playing it padded with silence puts a gap right after the start.
/// A short sound that never fills a period still plays once this has passed.
/// 200 ms, not 50: under load (CI's TCG) a program's first period can take longer
/// than 50 ms to arrive, and the padded partial period split the start again.
const START_HOLD_TICKS: u64 = 200;

#[derive(Clone, Copy)]
struct Note { hz: u32, frames: u32, volume: u16 }

/// The sound chip BOOT leased Bell: a virtio sound card (virtual machines) or an
/// Intel HD Audio controller (real PCs, and QEMU's intel-hda).
enum Card {
    /// `input`: the card's first input stream (a microphone), when it has one.
    Virtio { card: VirtIOSound<PoolHal, LeaseTransport>, stream: u32, input: Option<u32> },
    Hda(crate::hda::Hda),
    /// A USB sound card SexUSB drives: periods go through `sex_pdx::usb_audio`'s ring,
    /// and one is done once SexUSB has taken its last frame (`ends`, by token).
    Usb { link: sex_pdx::usb_audio::Shared, ends: [u64; IN_FLIGHT], next: u16 },
}
impl Card {
    fn done(&mut self, token: u16) -> bool {
        match self {
            Card::Virtio { card, .. } => card.pcm_xfer_ok(token).is_ok(),
            Card::Hda(h) => h.done(token),
            Card::Usb { link, ends, .. } => link.card().is_none() || link.taken() >= ends[token as usize % IN_FLIGHT],
        }
    }
    fn submit(&mut self, period: &[u8; PERIOD_BYTES]) -> Result<u16, &'static str> {
        match self {
            Card::Virtio { card, stream, .. } => card.pcm_xfer_nb(*stream, period).map_err(|e| {
                sex_pdx::serial_record!("[bell.sound.xfer.error] {:?}", e); "xfer" }),
            Card::Hda(h) => h.submit(period).ok_or("ring_full"),
            Card::Usb { link, ends, next } => {
                if link.card().is_none() { return Err("usb_gone"); }
                let frames = unsafe { core::slice::from_raw_parts(period.as_ptr() as *const [i16; 2], PERIOD_FRAMES) };
                if link.write(frames) != PERIOD_FRAMES { return Err("usb_full"); }
                let token = *next;
                ends[token as usize % IN_FLIGHT] = link.written();
                *next = next.wrapping_add(1);
                Ok(token)
            }
        }
    }
    /// True when the card interrupts at each period end (an HD Audio controller with
    /// an MSI/MSI-X vector), so Bell may sleep until then instead of every tick.
    fn irq(&self) -> bool { matches!(self, Card::Hda(h) if h.interrupts()) }
    fn arm(&mut self, on: bool) { if let Card::Hda(h) = self { h.arm(on) } }
    fn silence(&mut self) { if let Card::Hda(h) = self { h.silence_playback() } }
    fn ack(&mut self) -> u32 { match self { Card::Hda(h) => h.ack(), _ => 0 } }
    /// Whether a period can go to the chip now, checked before mixing one.
    fn room(&mut self) -> bool {
        match self {
            Card::Virtio { .. } => true,
            Card::Hda(h) => h.room(),
            Card::Usb { link, .. } => link.card().is_some() && link.room() >= PERIOD_FRAMES as u64,
        }
    }
    /// The HD Audio stream runs from the start; a virtio stream starts once fed.
    fn start(&mut self) -> bool {
        match self {
            Card::Virtio { card, stream, .. } => card.pcm_start(*stream).is_ok(),
            Card::Hda(_) | Card::Usb { .. } => true,
        }
    }
    fn stream(&self) -> u32 { match self { Card::Virtio { stream, .. } => *stream, _ => 0 } }
    fn name(&self) -> &'static str { match self { Card::Virtio { .. } => "virtio", Card::Hda(_) => "hda", Card::Usb { .. } => "usb" } }
    /// The outputs word: how many, their kinds, and which play.
    fn outputs(&self) -> u64 {
        match self {
            Card::Virtio { .. } => mixer::outputs(1, &[mixer::VIRTUAL]),
            Card::Usb { .. } => mixer::outputs(1, &[mixer::USB]),
            Card::Hda(h) => {
                let mut kinds = [0u8; mixer::MAX_OUTPUTS];
                let n = h.outputs.min(mixer::MAX_OUTPUTS);
                for (k, kind) in kinds.iter_mut().enumerate().take(n) {
                    *kind = match (h.display(k), h.output(k).map(|o| o.0)) {
                        (Some(crate::hdmi::Display::Hdmi), _) => mixer::HDMI,
                        // Codec pin caps describe possible transports; only the GPU's
                        // active SOR route can disambiguate HDMI from DisplayPort.
                        (Some(crate::hdmi::Display::HdmiOrDisplayPort), _) => mixer::OTHER,
                        (Some(crate::hdmi::Display::DisplayPort), _) => mixer::DISPLAYPORT,
                        (None, Some(d @ 0..=2)) => d as u8,
                        _ => mixer::OTHER,
                    };
                }
                mixer::outputs(h.on as u8, &kinds[..n]) | if h.auto { mixer::OUTPUTS_AUTO } else { 0 }
            }
        }
    }
    fn select(&mut self, mask: u64) -> bool {
        match self {
            Card::Virtio { .. } | Card::Usb { .. } => mask & 1 == 1 || mask == mixer::AUTO,
            // The person's own pick stops Bell following the jack; AUTO resumes it.
            Card::Hda(h) if mask == mixer::AUTO => { h.auto = true; let home = h.home; h.select(home); h.follow_jack(); true }
            Card::Hda(h) => { let ok = mask <= 0xFF && h.select(mask as u32); if ok { h.auto = false; } ok }
        }
    }
    /// Looks at the headphone jack, at most twice a second.
    fn follow_jack(&mut self) {
        if let Card::Hda(h) = self {
            static mut LAST: u64 = 0;
            let now = sex_pdx::get_ticks();
            if now.wrapping_sub(unsafe { LAST }) < 500 { return; }
            unsafe { LAST = now };
            h.follow_jack();
        }
    }
    /// A USB card with no microphone of its own records from the card it took over
    /// from (the laptop's microphone next to USB speakers).
    fn has_input(&self) -> bool {
        match self { Card::Virtio { input, .. } => input.is_some(), Card::Hda(h) => h.has_mic(), Card::Usb { .. } => parked().is_some_and(|c| c.has_input()) }
    }
    /// Starts or stops the microphone stream.
    fn input_run(&mut self, on: bool) -> bool {
        match self {
            Card::Virtio { card, input: Some(i), .. } => if on { card.pcm_start(*i).is_ok() } else { card.pcm_stop(*i).is_ok() },
            Card::Hda(h) => if on { h.mic_start() } else { h.mic_stop() },
            Card::Usb { .. } => parked().is_some_and(|c| c.input_run(on)),
            _ => false,
        }
    }
    /// Asks for one more period from the microphone. The HD Audio input stream runs
    /// on its own ring and needs no asking.
    fn input_ask(&mut self) -> bool {
        match self {
            Card::Virtio { card, input: Some(i), .. } => card.pcm_capture_nb(*i).is_ok(),
            Card::Usb { .. } => parked().is_some_and(|c| c.input_ask()),
            _ => false,
        }
    }
    /// A period the microphone filled, if one is back, copied into `out`: its length.
    fn input_take(&mut self, out: &mut [u8; PERIOD_BYTES]) -> Option<usize> {
        match self {
            Card::Virtio { card, input: Some(_), .. } => card.pcm_capture_take().ok().flatten().map(|(_, f)| {
                let n = f.len().min(PERIOD_BYTES);
                out[..n].copy_from_slice(&f[..n]);
                n
            }),
            Card::Hda(h) => h.mic_take(out).then_some(crate::hda::PERIOD_BYTES.min(PERIOD_BYTES)),
            Card::Usb { .. } => parked().and_then(|c| c.input_take(out)),
            _ => None,
        }
    }
}

/// Capture periods kept with the device while someone listens.
const LISTEN_AHEAD: usize = 4;
/// The period the microphone handed back last, kept off the service's small stack.
static mut HEARD: [u8; PERIOD_BYTES] = [0; PERIOD_BYTES];

/// Direct PCM FIFO for `OP_BELL_PCM` (64 KiB = 16,384 stereo 48 kHz frames ≈ 341 ms).
const PCM_RING_FRAMES: usize = 16_384;
static mut PCM_RING: [[i16; 2]; PCM_RING_FRAMES] = [[0; 2]; PCM_RING_FRAMES];

struct Player {
    card: Card,
    /// False when the person selected HDMI only.  The primary controller keeps
    /// its clock but receives zeroes, preserving stream accounting and capture.
    primary_on: bool,
    started: bool,
    notes: [Note; NOTES],
    head: usize,
    len: usize,
    done: u32,     // frames of the current note already rendered
    phase: u32,    // 0..2^32 is one cycle
    pcm_head: usize,
    pcm_len: usize,
    tokens: [u16; IN_FLIGHT],
    first: usize,
    flying: usize,
    period: [u8; PERIOD_BYTES],
    played: u64,
    streams: [Option<Stream>; STREAMS],
    /// Frames each stream gave each in-flight period, credited to PLAYED when the
    /// card hands that period back.
    took: [[u16; STREAMS]; IN_FLIGHT],
    /// The microphone stream runs; `asked` periods are with the device.
    hearing: bool,
    asked: usize,
    heard: u64,
    /// The microphone is a USB one (headset or microphone, through SexUSB), not the card's.
    mic_usb: bool,
    /// The microphone is the built-in one on the audio DSP (`crate::dsp`).
    mic_dsp: bool,
    /// The `mixer::inputs` word: which microphones there are and which records.
    inputs: u64,
}
/// The period being mixed, kept off the service's small stack.
static mut MIX: [[i32; 2]; PERIOD_FRAMES] = [[0; 2]; PERIOD_FRAMES];
fn mix() -> &'static mut [[i32; 2]; PERIOD_FRAMES] { unsafe { &mut *core::ptr::addr_of_mut!(MIX) } }
static mut PLAYER: Option<Player> = None;
fn player() -> Option<&'static mut Player> { unsafe { (*core::ptr::addr_of_mut!(PLAYER)).as_mut() } }

/// sin(2πx) for x in [0,1), Bhaskara I's approximation (error < 0.2%); no libm here.
fn sine(phase: u32) -> f32 {
    let half = phase >= 1 << 31;
    let x = (phase & 0x7fff_ffff) as f32 / 2147483648.0 * 180.0; // degrees in [0,180)
    let p = x * (180.0 - x);
    let s = 4.0 * p / (40500.0 - p);
    if half { -s } else { s }
}

impl Player {
    fn outputs(&self) -> u64 {
        let primary = self.card.outputs();
        let n = mixer::outputs_count(primary) as usize;
        if n >= mixer::MAX_OUTPUTS || display_route().is_none() { return primary; }
        let mut kinds = [0u8; mixer::MAX_OUTPUTS];
        for (k, kind) in kinds.iter_mut().enumerate().take(n) { *kind = mixer::output_kind(primary, k); }
        kinds[n] = mixer::HDMI;
        let hdmi = display_route().is_some_and(|r| r.wanted && r.hda.display_ready());
        let on = (if self.primary_on { mixer::outputs_on(primary) } else { 0 }) | ((hdmi as u8) << n);
        mixer::outputs(on, &kinds[..n + 1]) | (primary & mixer::OUTPUTS_AUTO)
    }

    fn select_outputs(&mut self, mask: u64) -> bool {
        if mask == mixer::AUTO {
            self.primary_on = true;
            if let Some(route) = display_route() {
                route.hda.silence_playback();
                route.wanted = false;
                route.hda.arm(false);
            }
            return self.card.select(mask);
        }
        let primary_count = mixer::outputs_count(self.card.outputs()) as usize;
        let hdmi_bit = 1u64 << primary_count;
        // Spindle's `volume output all` sends 0xff for every card. Limit it
        // to the outputs this Bell instance actually exposes.
        let mask = if mask == 0xff {
            (hdmi_bit << usize::from(display_route().is_some())) - 1
        } else { mask };
        if mask == 0 || mask & !(hdmi_bit | (hdmi_bit - 1)) != 0 { return false; }
        let want_hdmi = mask & hdmi_bit != 0;
        if want_hdmi && display_route().is_none() { return false; }
        let primary = mask & (hdmi_bit - 1);
        if primary != 0 && !self.card.select(primary) { return false; }
        if primary == 0 { self.card.silence(); }
        self.primary_on = primary != 0;
        if let Some(route) = display_route() {
            if !want_hdmi { route.hda.silence_playback(); }
            route.wanted = want_hdmi;
            route.hda.arm(want_hdmi);
        }
        true
    }

    /// A paused stream doesn't count: Bell rests until the program kicks it again.
    fn streaming(&self) -> bool { self.streams.iter().flatten().any(|st| st.active && !crate::restricted::denied(st.pd) && st.ring.load(ring::PAUSED) == 0) }

    fn silence_outputs(&mut self) {
        self.card.silence();
        if let Some(route) = display_route() { route.hda.silence_playback(); }
    }

    /// Mixes the next period of notes, direct PCM, and streams into `period`, noting
    /// how many frames each stream gave in `took[slot]`. False when there is nothing to play.
    /// With `hold`, an open stream with less than a period queued gives nothing yet,
    /// so a stream that is behind waits for a whole period instead of playing in
    /// crumbs between silences.
    fn render(&mut self, slot: usize, hold: bool) -> bool {
        if self.len == 0 && self.pcm_len == 0 && !self.streaming() { return false; }
        let mix = mix();
        *mix = [[0; 2]; PERIOD_FRAMES];
        let master = master_gain();
        for frame in 0..PERIOD_FRAMES {
            if self.len == 0 { break; }
            let note = self.notes[self.head];
            // 5 ms ramps at both ends keep notes from clicking.
            let ramp = (RATE / 200).min(note.frames / 2).max(1);
            let edge = self.done.min(note.frames - 1 - self.done.min(note.frames - 1)).min(ramp);
            let gain = note.volume as f32 / 100.0 * 0.5 * 32767.0 * edge as f32 / ramp as f32 * master as f32 / 65536.0;
            let s = if note.hz == 0 { 0.0 } else { sine(self.phase) * gain };
            self.phase = self.phase.wrapping_add(((note.hz as u64) << 32).wrapping_div(RATE as u64) as u32);
            self.done += 1;
            if self.done >= note.frames {
                self.head = (self.head + 1) % NOTES; self.len -= 1; self.done = 0; self.phase = 0;
            }
            mix[frame] = [s as i32, s as i32];
        }
        if self.pcm_len > 0 && (!hold || self.pcm_len >= PERIOD_FRAMES) {
            let pcm_ring = unsafe { &*core::ptr::addr_of!(PCM_RING) };
            let pcm_n = self.pcm_len.min(PERIOD_FRAMES);
            for frame in 0..pcm_n {
                let [l, r] = pcm_ring[self.pcm_head];
                self.pcm_head = (self.pcm_head + 1) % PCM_RING_FRAMES;
                mix[frame][0] += (l as i64 * master as i64 >> 16) as i32;
                mix[frame][1] += (r as i64 * master as i64 >> 16) as i32;
            }
            self.pcm_len -= pcm_n;
        }
        for (i, entry) in self.streams.iter_mut().enumerate() {
            self.took[slot][i] = 0;
            let Some(st) = entry.as_mut() else { continue };
            if crate::restricted::denied(st.pd){st.active=false;continue;}
            if !st.active { continue; }
            let r = st.ring;
            let (written, mut taken) = (r.load(ring::WRITTEN), r.load(ring::TAKEN));
            // The program dropped what it queued (it seeked): skip it, counted as played.
            let skip = r.load(ring::SKIP_TO);
            if skip > taken && skip <= written {
                r.store(ring::PLAYED, r.load(ring::PLAYED) + (skip - taken));
                taken = skip;
                r.store(ring::TAKEN, taken);
                st.frac = 0;
            }
            if r.load(ring::PAUSED) != 0 { continue; }
            // A program owns only its own ring: a counter it bent is clamped, not trusted.
            let have = written.saturating_sub(taken).min(ring::FRAMES) as usize;
            let rate = crate::resample::rate_of(r.load(ring::RATE_HZ));
            let step = crate::resample::step(rate);
            // Input a whole period needs: its frames at the program's rate, and one to blend.
            let need = if rate == crate::resample::OUT_RATE { PERIOD_FRAMES } else { ((PERIOD_FRAMES as u64 * step + st.frac as u64) >> 16) as usize + 2 };
            let starting = st.start != 0 && sex_pdx::get_ticks().wrapping_sub(st.start) < START_HOLD_TICKS;
            if (hold || starting) && have < need && r.load(ring::OPEN) != 0 { continue; }
            st.start = 0;
            let n = have.min(PERIOD_FRAMES);
            // A muted program's sound is taken and counted as played, so its clock
            // runs on, but not heard.
            // Its gain in 1/65536: what the program asks, times the person's row
            // volume and master volume.
            let m = settings();
            let gain = if crate::sound_muted(st.pd) || m.rows_muted[i] { 0 } else {
                (r.load(ring::VOLUME).min(100) * m.rows[i] as u64 * master as u64 / 10_000) as i64
            };
            let frames = r.frames();
            let read = |f: usize| unsafe { core::ptr::read_volatile(frames.add(((taken + f as u64) % ring::FRAMES) as usize)) };
            // Frames of the program's taken, and frames of the mix made.
            let (used, made) = if rate == crate::resample::OUT_RATE {
                for (f, out) in mix.iter_mut().enumerate().take(n) {
                    let [l, rr] = read(f);
                    out[0] += (l as i64 * gain >> 16) as i32;
                    out[1] += (rr as i64 * gain >> 16) as i32;
                }
                (n, n)
            } else {
                let made = crate::resample::outputs(have, st.frac, step, PERIOD_FRAMES);
                let (used, frac) = crate::resample::mix_into(&mut mix[..], made, have, st.frac, step, gain, read);
                st.frac = frac;
                // A closed stream's last frame has no next to blend with: it is done.
                if made == 0 && r.load(ring::OPEN) == 0 { st.frac = 0; (have, 0) } else { (used, made) }
            };
            r.store(ring::TAKEN, taken + used as u64);
            self.took[slot][i] = used as u16;
            if made == 0 && r.load(ring::OPEN) == 0 {
                st.active = false;
                // The next run may be a program built before the doorbell.
                r.store(ring::DOORBELL, 0);
                sex_pdx::serial_record!("[bell.sound.stream.closed] row={} taken={}", i, taken);
            }
        }
        for (frame, [l, r]) in mix.iter().enumerate() {
            let (l, r) = ((*l).clamp(-32768, 32767) as i16, (*r).clamp(-32768, 32767) as i16);
            let at = frame * FRAME_BYTES;
            self.period[at..at + 2].copy_from_slice(&l.to_le_bytes());
            self.period[at + 2..at + 4].copy_from_slice(&r.to_le_bytes());
        }
        true
    }

    /// Rows whose program wants the microphone and may have it.
    fn listener(&self, i: usize) -> bool {
        self.streams[i].is_some_and(|st| !crate::restricted::denied(st.pd) && st.ring.load(ring::LISTEN) == 1 && settings().mic[i])
    }
    fn listening(&self) -> bool { (0..STREAMS).any(|i| self.listener(i)) }

    /// The microphone: tell each asking program where it stands, run the input stream
    /// while anyone may listen, and copy what it hears into each listener's ring.
    fn listen_pump(&mut self) {
        // Which microphones there are, and which records: a program's own pick while
        // it listens, else the person's, else a USB mic, a plugged-in headset, then the
        // built-in mics (on the audio DSP when there is one, else the card's own input).
        let usb = usb_link().filter(|l| l.mic().is_some());
        let dsp = crate::dsp::get().is_some();
        let card = self.card.has_input();
        let jack = card && self.jack_mic();
        let mut present = 0u8;
        if usb.is_some() { present |= 1 << mixer::INPUT_USB; }
        if jack { present |= 1 << mixer::INPUT_HEADSET; }
        if dsp || (card && !jack) { present |= 1 << mixer::INPUT_BUILT_IN; }
        let has = |k: u8| k != mixer::INPUT_AUTO && k < mixer::INPUT_KINDS && present & 1 << k != 0;
        let asked = (0..STREAMS).filter(|&i| self.listener(i))
            .map(|i| self.streams[i].map_or(0, |st| st.ring.load(ring::INPUT)) as u8).find(|&k| has(k));
        let chosen = settings().input;
        let kind = asked.or(Some(chosen).filter(|&k| has(k))).unwrap_or_else(|| {
            [mixer::INPUT_USB, mixer::INPUT_HEADSET, mixer::INPUT_BUILT_IN].into_iter().find(|&k| has(k)).unwrap_or(mixer::INPUT_AUTO)
        });
        let (use_usb, use_dsp) = (kind == mixer::INPUT_USB, kind == mixer::INPUT_BUILT_IN && dsp);
        if use_usb != self.mic_usb || use_dsp != self.mic_dsp {
            if self.hearing { self.input_run(false); self.hearing = false; self.asked = 0; }
            self.mic_usb = use_usb;
            self.mic_dsp = use_dsp;
            sex_pdx::serial_record!("[bell.mic.source] input={} usb={} dsp={} vendor={:#06x} product={:#06x}", mixer::input_name(kind),
                use_usb as u8, use_dsp as u8, usb.and_then(|l| l.mic()).map_or(0, |m| m.0), usb.and_then(|l| l.mic()).map_or(0, |m| m.1));
        }
        let input = present != 0;
        let used = if input && self.listening() { kind } else { mixer::INPUT_AUTO };
        let word = mixer::inputs(present, used, chosen);
        if word != self.inputs {
            self.inputs = word;
            sex_pdx::serial_record!("[bell.mic.inputs] present={:#x} used={} chosen={}", present, mixer::input_name(used), mixer::input_name(chosen));
        }
        for st in self.streams.iter().flatten() {
            if !crate::restricted::denied(st.pd) && st.ring.load(ring::INPUTS) != word { st.ring.store(ring::INPUTS, word); }
        }
        for (i, st) in self.streams.iter().enumerate() {
            let Some(st) = st else { continue };
            if crate::restricted::denied(st.pd){continue;}
            let want = st.ring.load(ring::LISTEN) == 1;
            let mic = if !want { ring::MIC_OFF } else if !input { ring::MIC_NONE }
                else if settings().mic[i] { ring::MIC_ON } else { ring::MIC_WAITING };
            if st.ring.load(ring::MIC) != mic { st.ring.store(ring::MIC, mic); sex_pdx::serial_record!("[bell.mic.row] row={} state={}", i, mic); }
        }
        let on = input && self.listening();
        if on != self.hearing {
            let ok = self.input_run(on);
            self.hearing = on;
            sex_pdx::serial_record!("[bell.mic] on={} ok={} heard={}", on as u8, ok as u8, self.heard);
        }
        // Periods come back in order; while no one listens they are dropped.
        let heard = unsafe { &mut *core::ptr::addr_of_mut!(HEARD) };
        while let Some(len) = self.input_take(heard) {
            let frames = &heard[..len];
            self.asked = self.asked.saturating_sub(1);
            if !self.hearing { continue; }
            let n = (frames.len() / FRAME_BYTES) as u64;
            let (mic_vol, mic_muted) = { let m = settings(); (m.mic_volume.min(100), m.mic_muted) };
            let silence_mic = mic_muted || mic_vol == 0;
            for i in 0..STREAMS {
                if !self.listener(i) { continue; }
                let r = self.streams[i].unwrap().ring;
                let at = r.load(ring::HEARD);
                let slots = r.heard();
                for f in 0..n as usize {
                    let pair = if silence_mic {
                        [0, 0]
                    } else {
                        let b = &frames[f * FRAME_BYTES..];
                        let l = i16::from_le_bytes([b[0], b[1]]);
                        let right = i16::from_le_bytes([b[2], b[3]]);
                        if mic_vol == 100 {
                            [l, right]
                        } else {
                            [((l as i32 * mic_vol as i32) / 100) as i16, ((right as i32 * mic_vol as i32) / 100) as i16]
                        }
                    };
                    unsafe { core::ptr::write_volatile(slots.add(((at + f as u64) % ring::CAPTURE_FRAMES) as usize), pair) };
                }
                r.store(ring::HEARD, at + n);
            }
            if self.heard == 0 { sex_pdx::serial_record!("[bell.mic.first] frames={}", n); }
            self.heard += n;
        }
        while self.hearing && !self.mic_usb && !self.mic_dsp && self.asked < LISTEN_AHEAD && self.card.input_ask() { self.asked += 1; }
    }

    /// A headset microphone plugged into the HD Audio card, looked at once a second
    /// (each look is a codec verb per sensing jack).
    fn jack_mic(&mut self) -> bool {
        static mut LAST: (u64, bool) = (0, false);
        let now = sex_pdx::get_ticks();
        let (at, was) = unsafe { LAST };
        if at != 0 && now.wrapping_sub(at) < 1000 { return was; }
        let plugged = match &mut self.card { Card::Hda(h) => h.jack_mic_plugged(), _ => false };
        unsafe { LAST = (now.max(1), plugged) };
        plugged
    }

    /// Starts or stops whichever microphone is in use.
    fn input_run(&mut self, on: bool) -> bool {
        if self.mic_dsp {
            return crate::dsp::get().is_some_and(|d| if on { d.start() } else { d.stop() });
        }
        match usb_link().filter(|_| self.mic_usb) {
            Some(l) => { l.set_listen(on); true }
            None => self.card.input_run(on),
        }
    }
    /// What the microphone in use heard since last asked, as S16 stereo bytes in `out`.
    fn input_take(&mut self, out: &mut [u8; PERIOD_BYTES]) -> Option<usize> {
        if self.mic_dsp {
            return crate::dsp::get().and_then(|d| d.take(out).then_some(crate::hda::PERIOD_BYTES.min(PERIOD_BYTES)));
        }
        let Some(l) = usb_link().filter(|_| self.mic_usb) else { return self.card.input_take(out) };
        let frames = unsafe { core::slice::from_raw_parts_mut(out.as_mut_ptr() as *mut [i16; 2], PERIOD_FRAMES) };
        let n = l.read_heard(frames);
        (n > 0).then_some(n * FRAME_BYTES)
    }

    /// Drops the periods in flight when the card changes: the old card plays them out
    /// (or they are lost with it), but each stream's frames in them are counted as
    /// played, or the stream would wait for them forever.
    fn forget_flying(&mut self) {
        while self.flying > 0 {
            for (i, st) in self.streams.iter().enumerate() {
                let n = self.took[self.first][i];
                if let (Some(st), true) = (st, n > 0) { if crate::restricted::denied(st.pd){continue;} st.ring.store(ring::PLAYED, st.ring.load(ring::PLAYED) + n as u64); }
                self.took[self.first][i] = 0;
            }
            self.first = (self.first + 1) % IN_FLIGHT; self.flying -= 1;
        }
        self.first = 0;
    }

    fn pump(&mut self) {
        display_poll();
        self.card.follow_jack();
        self.listen_pump();
        // Reap finished periods in order; the device returns them as it plays.
        while self.flying > 0 {
            if !self.card.done(self.tokens[self.first]) { break; }
            for (i, st) in self.streams.iter().enumerate() {
                let n = self.took[self.first][i];
                if let (Some(st), true) = (st, n > 0) { if crate::restricted::denied(st.pd){continue;} st.ring.store(ring::PLAYED, st.ring.load(ring::PLAYED) + n as u64); }
            }
            self.first = (self.first + 1) % IN_FLIGHT; self.flying -= 1; self.played += 1;
        }
        while self.flying < IN_FLIGHT && self.card.room() {
            let slot = (self.first + self.flying) % IN_FLIGHT;
            let notes = self.len > 0;
            let pcm_before = self.pcm_len;
            if !self.render(slot, self.flying >= MIN_AHEAD) { break; }
            let pcm_used = pcm_before != self.pcm_len;
            // A stream that is open but has nothing queued yet (it is starting, or
            // its program is busy) gets a few periods of silence, not the whole
            // window: what it writes next then plays within ~130 ms instead of
            // after half a second of silence already handed to the card.
            if !notes && !pcm_used && self.took[slot].iter().all(|&n| n == 0) && self.flying >= MIN_AHEAD { break; }
            let mut period = self.period;
            // A Bluetooth headset is up: the mix goes to Cufflinks, the card plays
            // silence (and keeps the clock).
            if let Some(bt) = bt_ring() {
                let on = bt.sink();
                if on != bt_was_on() {
                    unsafe { *core::ptr::addr_of_mut!(BT_ON) = on };
                    sex_pdx::serial_record!("[bell.bt.sink] on={} sinks={} dropped={}", on as u8, bt.sinks(), bt.dropped());
                }
                if on { bt.push_bytes(&period); period = [0; PERIOD_BYTES]; }
            }
            if let Some(route) = display_route().filter(|r| r.wanted) {
                if route.hda.room() { let _ = route.hda.submit(&period); }
            }
            if !self.primary_on { period = [0; PERIOD_BYTES]; }
            match self.card.submit(&period) {
                Ok(token) => { self.tokens[(self.first + self.flying) % IN_FLIGHT] = token; self.flying += 1; }
                Err(_) => {
                    // The period never reaches the card, but its frames were taken from
                    // the streams' rings: count them as played, as forget_flying does,
                    // so a program's clock does not fall behind for good.
                    for (i, st) in self.streams.iter().enumerate() {
                        let n = self.took[slot][i];
                        if let (Some(st), true) = (st, n > 0) { if !crate::restricted::denied(st.pd) { st.ring.store(ring::PLAYED, st.ring.load(ring::PLAYED) + n as u64); } }
                        self.took[slot][i] = 0;
                    }
                    self.len = 0;
                    break;
                }
            }
        }
        if !self.started && self.flying > 0 {
            self.started = self.card.start();
            sex_pdx::serial_record!("[bell.sound.started] stream={} ok={}", self.card.stream(), self.started as u8);
        }
    }
}

/// Bell's side of the Bluetooth audio region (`sex_pdx::bt_audio`), when BOOT
/// paired it with Cufflinks.
static mut BT: Option<sex_pdx::bt_audio::Shared> = None;
static mut BT_ON: bool = false;
static mut GA104_ELD_VERIFIED: bool = false;
struct DisplayRoute {
    hda: crate::hda::Hda, slot: u64, view: m::RegionView, wanted: bool,
    gpu_epoch: u64, last_peer: u64, logged_peer_retry: bool, last_sense: u64,
}
static mut GA104_ROUTE: Option<DisplayRoute> = None;
static mut GA104_TEST_PERIOD: [u8; crate::hda::PERIOD_BYTES] = [0; crate::hda::PERIOD_BYTES];
fn bt_ring() -> Option<sex_pdx::bt_audio::Shared> { unsafe { *core::ptr::addr_of!(BT) } }
fn bt_was_on() -> bool { unsafe { *core::ptr::addr_of!(BT_ON) } }

/// The master volume for Cufflinks (a headset with absolute volume follows it).
fn bt_publish() { if let Some(b) = bt_ring() { let m = settings(); b.set_master(m.master, m.muted); } }

fn bt_init() {
    use sex_pdx::bt_audio as b;
    let ok = sex_pdx::memory_region_info(b::SLOT).ok().filter(|i| i.region_id == b::REGION_ID && i.length == b::BYTES
        && i.peer_pd == Some(sex_pdx::bt_hci::CUFFLINKS_PD) && i.rights == m::QUERY_VIEW | m::READ | m::WRITE)
        .and_then(|_| sex_pdx::memory_region_full_view(b::SLOT, m::QUERY_VIEW | m::READ | m::WRITE).ok())
        .filter(|v| v.virtual_address != 0 && v.length >= b::BYTES);
    if let Some(v) = ok { unsafe { *core::ptr::addr_of_mut!(BT) = Some(b::Shared::at(v.virtual_address as *mut u8)) }; }
    bt_publish();
    sex_pdx::serial_record!("[bell.bt.route] region={}", ok.is_some() as u8);
}

/// Take the BOOT lease, if there is one, and ready the card's first output stream.
pub fn init() {
    bt_init();
    probe_ga104_display_audio(false);
    match open() {
        Ok(p) => {
            sex_pdx::serial_record!("[bell.sound.ready] card={} stream={} rate={} channels={} period_bytes={}",
                p.card.name(), p.card.stream(), RATE, CHANNELS, PERIOD_BYTES);
            unsafe { *core::ptr::addr_of_mut!(PLAYER) = Some(p) };
        }
        Err(reason) => sex_pdx::serial_record!("[bell.sound.absent] reason={}", reason),
    }
}

/// Snapshot the GA104 standard HDA header without reset, CORB/RIRB, bus mastering,
/// or GPU-private MMIO. Laptop audio remains the active card.
/// A hot-swapped Bell finds the GA104 sound function's lease parked and its identity
/// refused. Bell resets that controller itself (CRST), so it may take the lease back
/// even when the earlier run left it dirty. Only leases behind the graphics card's port
/// answer `lease`, and only while the card has power.
fn reclaim_ga104_leases() {
    for slot in sex_pdx::device::EXTRA_SLOT_BASE..sex_pdx::device::EXTRA_SLOT_BASE + sex_pdx::device::EXTRA_SLOTS {
        if sex_pdx::device_identity(slot).is_ok() { continue; }
        let Ok(state) = c::lease(slot) else { continue };
        if state.held || !state.powered { continue; }
        let claimed = c::lease_claim(slot, state.generation, true);
        sex_pdx::serial_record!("[bell.hdmi.ga104.lease] slot={} generation={} dirty={} claimed={:?}",
            slot, state.generation, state.dirty as u8, claimed);
    }
}

fn probe_ga104_display_audio(verify: bool) -> Option<crate::hda::DisplayProbe> {
    reclaim_ga104_leases();
    for slot in sex_pdx::device::EXTRA_SLOT_BASE..sex_pdx::device::EXTRA_SLOT_BASE + sex_pdx::device::EXTRA_SLOTS {
        let Ok(identity) = sex_pdx::device_identity(slot) else { continue };
        if identity.vendor != 0x10de || identity.product != 0x228b { continue; }
        let Ok(info) = sex_pdx::memory_region_info(slot) else {
            sex_pdx::serial_record!("[bell.hdmi.ga104] slot={} stage=lease reason=no_region", slot); return None;
        };
        if info.rights != m::QUERY_VIEW | m::READ | m::WRITE || info.peer_pd.is_some() {
            sex_pdx::serial_record!("[bell.hdmi.ga104] slot={} stage=lease reason=rights", slot); return None;
        }
        let Ok(view) = sex_pdx::memory_region_full_view(slot, m::QUERY_VIEW | m::READ | m::WRITE) else {
            sex_pdx::serial_record!("[bell.hdmi.ga104] slot={} stage=lease reason=no_view", slot); return None;
        };
        if view.virtual_address == 0 || view.length < 0x6c || view.dma_address.is_some() {
            sex_pdx::serial_record!("[bell.hdmi.ga104] slot={} stage=lease reason=invalid_view bytes={}", slot, view.length); return None;
        }
        let Ok(command) = sex_pdx::device_command(slot, c::MEMORY as u64, 0) else {
            sex_pdx::serial_record!("[bell.hdmi.ga104] slot={} stage=command reason=denied", slot); return None;
        };
        if command.after & c::MEMORY == 0 {
            sex_pdx::serial_record!("[bell.hdmi.ga104] slot={} stage=command reason=memory_off after={:#06x}", slot, command.after); return None;
        }
        let base = view.virtual_address as usize;
        let r8 = |at: usize| unsafe { ((base + at) as *const u8).read_volatile() };
        let r16 = |at: usize| unsafe { ((base + at) as *const u16).read_volatile() };
        let r32 = |at: usize| unsafe { ((base + at) as *const u32).read_volatile() };
        sex_pdx::serial_record!("[bell.hdmi.ga104] slot={} stage=header gcap={:#06x} vmin={} vmaj={} outpay={:#06x} inpay={:#06x} gctl={:#010x} statests={:#06x} wallclk={:#010x} bus_master=0 next=codec_reset_eld",
            slot, r16(0x00), r8(0x02), r8(0x03), r16(0x04), r16(0x06), r32(0x08), r16(0x0e), r32(0x30));
        if !verify { return None; }
        let lease = sex_pdx::device::at_slot(slot);
        let gcap = r16(0x00);
        sex_pdx::serial_record!("[bell.hdmi.ga104.pcm_gate] slot={} output_streams={} input_streams={} vectors={} irq_mode={} dma=0 bus_master=0",
            slot, gcap >> 12 & 0xf, gcap >> 8 & 0xf, lease.map_or(0, |l| l.vectors),
            lease.map_or("none", |l| l.mode.name()));
        return match crate::hda::probe_display_codec(view) {
            Ok(probe) => Some(probe),
            Err(reason) => { sex_pdx::serial_record!("[bell.hdmi.ga104.fail] stage=codec_reset_eld reason={}", reason); None }
        };
    }
    sex_pdx::serial_record!("[bell.hdmi.ga104] stage=lease reason=not_present");
    None
}

/// Called only after PD53 reports successful RM ELD publication.
pub fn verify_ga104_display_audio() -> Option<crate::hda::DisplayProbe> {
    // A fresh ELD probe resets the controller. Retire any older stream first.
    if !close_ga104_route("eld_reverify") { return None; }
    let probe = probe_ga104_display_audio(true);
    unsafe { GA104_ELD_VERIFIED = probe.is_some(); }
    probe
}

/// Turn an RM-published, ELD-proven display codec into Bell's persistent second
/// sink.  The dedicated grant is the only DMA address this requester receives.
pub fn open_ga104_route() -> Result<u64, &'static str> {
    let verified = unsafe { core::ptr::replace(core::ptr::addr_of_mut!(GA104_ELD_VERIFIED), false) };
    if !verified { return Err("eld_not_verified"); }
    if unsafe { (*core::ptr::addr_of!(GA104_ROUTE)).is_some() } { return Err("route_already_open"); }
    let peer = sex_pdx::crash_log::peer_state(sex_pdx::nvidia_gpu::BELL_GPU_STATE_SLOT)
        .map_err(|_| "gpu_epoch_unavailable")?;
    if !peer.live() { return Err("gpu_not_live"); }
    let slot = (sex_pdx::device::EXTRA_SLOT_BASE..sex_pdx::device::EXTRA_SLOT_BASE + sex_pdx::device::EXTRA_SLOTS)
        .find(|&slot| sex_pdx::device_identity(slot).is_ok_and(|i| i.vendor == 0x10de && i.product == 0x228b))
        .ok_or("no_ga104_hda")?;
    let view = sex_pdx::memory_region_full_view(slot, m::QUERY_VIEW | m::READ | m::WRITE).map_err(|_| "no_view")?;
    let info = sex_pdx::memory_region_info(c::SLOT_DISPLAY_HDA_DMA).map_err(|_| "no_display_dma")?;
    if info.region_id != c::DISPLAY_HDA_DMA_REGION_ID || info.length != c::DISPLAY_HDA_DMA_BYTES
        || info.peer_pd.is_some() || info.rights != m::QUERY_VIEW | m::READ | m::WRITE | m::DMA_ADDRESS
    { return Err("display_dma_ownership"); }
    let dma = sex_pdx::memory_region_full_view(c::SLOT_DISPLAY_HDA_DMA, info.rights).map_err(|_| "no_display_dma_view")?;
    if dma.dma_address.is_none() { return Err("display_dma_address"); }
    let pre = sex_pdx::device_command(slot, c::MEMORY as u64, c::BUS_MASTER as u64);
    if !pre.is_ok_and(|r| r.after & c::MEMORY != 0 && r.after & c::BUS_MASTER == 0) {
        let cleared = sex_pdx::device_command(slot, 0, c::BUS_MASTER as u64)
            .is_ok_and(|r| r.after & c::BUS_MASTER == 0);
        return Err(if cleared { "pre_dma_command" } else { "pre_dma_bm_uncertain" });
    }
    if !crate::hda::quiesce_display_controller(view) { return Err("pre_dma_quiesce"); }
    let command = sex_pdx::device_command(slot, c::BUS_MASTER as u64, 0);
    if !command.is_ok_and(|r| r.after & c::NIC_BITS == c::NIC_BITS) {
        let cleared = close_ga104_device(slot, view);
        return Err(if cleared { "bus_master_enable" } else { "bus_master_uncertain" });
    }
    let irq = sex_pdx::device::at_slot(slot).is_some_and(|l| l.vectors > 0)
        && sex_pdx::device::irq_unmask(slot, 0).is_ok();
    match crate::hda::Hda::open(view, dma, irq) {
        Ok(mut hda) => if hda.display_ready() {
            hda.arm(false);
            let now = sex_pdx::get_ticks();
            unsafe { *core::ptr::addr_of_mut!(GA104_ROUTE) = Some(DisplayRoute {
                hda, slot, view, wanted: false, gpu_epoch: peer.epoch, last_peer: now, logged_peer_retry: false, last_sense: now,
            }); }
            sex_pdx::serial_record!("[bell.hdmi.route] state=ready slot={} selected=0 irq={} gpu_epoch={}",
                slot, irq as u8, peer.epoch);
            Ok(peer.epoch)
        } else {
            let stopped = hda.shutdown();
            let cleared = close_ga104_device(slot, view);
            Err(if stopped && cleared { "eld_lost" } else { "route_cleanup_uncertain" })
        },
        Err(reason) => {
            let cleared = close_ga104_device(slot, view);
            Err(if cleared { reason } else { "route_cleanup_uncertain" })
        }
    }
}

/// A television that just became a ready sink takes the sound, the way a
/// plugged headphone does, but only while the outputs are on automatic. A
/// choice the person made by hand stays as it is.
pub fn follow_ga104_route() {
    let Some(p) = player() else { return };
    let primary = p.card.outputs();
    let auto = primary & mixer::OUTPUTS_AUTO != 0;
    let followed = auto && p.primary_on
        && p.select_outputs(1u64 << mixer::outputs_count(primary));
    sex_pdx::serial_record!("[bell.hdmi.route] state=follow auto={} selected={}", auto as u8, followed as u8);
}

/// The television went away: sound that played only there returns to the card.
fn unfollow_ga104_route() {
    let Some(p) = player() else { return };
    if p.primary_on { return; }
    p.primary_on = true;
    let restored = p.card.select(mixer::AUTO);
    sex_pdx::serial_record!("[bell.hdmi.route] state=unfollow restored={}", restored as u8);
}

fn close_ga104_device(slot: u64, view: m::RegionView) -> bool {
    let irq = sex_pdx::device::at_slot(slot).is_none_or(|l| l.vectors == 0)
        || sex_pdx::device::irq_mask(slot, 0).is_ok();
    let idle = crate::hda::quiesce_display_controller(view);
    let bm_off = sex_pdx::device_command(slot, 0, c::BUS_MASTER as u64)
        .is_ok_and(|r| r.after & c::BUS_MASTER == 0);
    irq && idle && bm_off
}

fn display_route() -> Option<&'static mut DisplayRoute> { unsafe { (*core::ptr::addr_of_mut!(GA104_ROUTE)).as_mut() } }

pub fn display_route_active() -> bool { unsafe { (*core::ptr::addr_of!(GA104_ROUTE)).is_some() } }

pub fn close_ga104_route(reason: &'static str) -> bool {
    let (slot, epoch, stopped, device) = {
        let Some(route) = display_route() else { return true };
        route.wanted = false;
        let stopped = route.hda.shutdown();
        let device = close_ga104_device(route.slot, route.view);
        // Keep the BOOT pool and route object pinned if cleanup is uncertain.
        // The periodic peer check will retry without exposing stale buffers.
        if !(stopped && device) { route.last_peer = sex_pdx::get_ticks().wrapping_sub(50); }
        (route.slot, route.gpu_epoch, stopped, device)
    };
    let closed = stopped && device;
    if closed {
        unsafe { *core::ptr::addr_of_mut!(GA104_ROUTE) = None; }
        unsafe { *core::ptr::addr_of_mut!(GA104_ELD_VERIFIED) = false; }
        unfollow_ga104_route();
    }
    sex_pdx::serial_record!("[bell.hdmi.route] state={} reason={} slot={} stopped={} device_off={} gpu_epoch={}",
        if closed { "closed" } else { "quarantine" }, reason, slot, stopped as u8, device as u8, epoch);
    closed
}

fn display_poll() {
    let now = sex_pdx::get_ticks();
    let reason = {
        let Some(route) = display_route() else { return };
        if now.wrapping_sub(route.last_peer) >= 50 {
            route.last_peer = now;
            use crate::hdmi_route::{check_peer, PeerPoll};
            let peer = sex_pdx::crash_log::peer_state(sex_pdx::nvidia_gpu::BELL_GPU_STATE_SLOT);
            match check_peer(peer, route.gpu_epoch) {
                PeerPoll::Live => None,
                PeerPoll::Retry => {
                    if !route.logged_peer_retry {
                        sex_pdx::serial_record!("[bell.hdmi.route] state=peer_retry gpu_epoch={}", route.gpu_epoch);
                        route.logged_peer_retry = true;
                    }
                    None
                }
                PeerPoll::Lost => Some("gpu_epoch_lost"),
                PeerPoll::Unavailable(status) => {
                    sex_pdx::serial_record!("[bell.hdmi.route] state=peer_unavailable status={} gpu_epoch={}",
                        status, route.gpu_epoch);
                    Some("gpu_peer_unavailable")
                }
            }
        } else { None }
        .or_else(|| {
            if now.wrapping_sub(route.last_sense) < 500 { return None; }
            route.last_sense = now;
            (!route.hda.display_ready()).then_some("eld_lost")
        })
    };
    if let Some(reason) = reason { let _ = close_ga104_route(reason); }
}

pub fn display_route_poll() { display_poll(); }

/// Run the GA104 on its dedicated DMA pool. The laptop HDA card and pool remain
/// live and untouched. Every exit masks IRQ, stops/reset the controller, and clears BM.
#[derive(Clone, Copy, Debug)]
pub struct Ga104PcmProof {
    pub silent_first: u32, pub silent_last: u32, pub final_lpib: u32,
    pub irq_completions: u64, pub periods_submitted: u32, pub periods_completed: u32,
    pub elapsed_ms: u64, pub stream_control: u32, pub stream_status: u8,
    pub stream_errors: u8,
    pub pin_sense: u32, pub audible: bool,
}

pub fn qualify_ga104_pcm(tone: bool) -> Result<Ga104PcmProof, &'static str> {
    // Consume the verified route even if a later resource or PCI operation
    // fails. A subsequent test needs a new RM ELD publication and pin probe.
    let verified = unsafe { core::ptr::replace(core::ptr::addr_of_mut!(GA104_ELD_VERIFIED), false) };
    if !verified { return Err("eld_not_verified"); }
    if display_route_active() { return Err("persistent_route_active"); }
    let slot = (sex_pdx::device::EXTRA_SLOT_BASE..sex_pdx::device::EXTRA_SLOT_BASE + sex_pdx::device::EXTRA_SLOTS)
        .find(|&slot| sex_pdx::device_identity(slot).is_ok_and(|i| i.vendor == 0x10de && i.product == 0x228b))
        .ok_or("no_ga104_hda")?;
    let view = sex_pdx::memory_region_full_view(slot, m::QUERY_VIEW | m::READ | m::WRITE).map_err(|_| "no_view")?;
    let info = sex_pdx::memory_region_info(c::SLOT_DISPLAY_HDA_DMA).map_err(|_| "no_display_dma")?;
    if info.region_id != c::DISPLAY_HDA_DMA_REGION_ID || info.length != c::DISPLAY_HDA_DMA_BYTES
        || info.peer_pd.is_some() || info.rights != m::QUERY_VIEW | m::READ | m::WRITE | m::DMA_ADDRESS
    { return Err("display_dma_ownership"); }
    let dma = sex_pdx::memory_region_full_view(c::SLOT_DISPLAY_HDA_DMA, info.rights).map_err(|_| "no_display_dma_view")?;
    if dma.dma_address.is_none() { return Err("display_dma_address"); }
    // First make BAR0 accessible with BM clear. Firmware or an earlier failed
    // probe may have left HDA ring pointers armed, so clear BM before touching
    // those registers. This operation needs no DMA capability.
    let before = sex_pdx::device_command(slot, c::MEMORY as u64, c::BUS_MASTER as u64);
    if !before.is_ok_and(|r| r.after & c::MEMORY != 0 && r.after & c::BUS_MASTER == 0) {
        // A PCI command error can follow partial mutation. A compensating
        // clear is required before returning, even if the first call failed.
        let cleared = sex_pdx::device_command(slot, 0, c::BUS_MASTER as u64)
            .map_err(|_| "pre_dma_bm_uncertain")?;
        if cleared.after & c::BUS_MASTER != 0 { return Err("pre_dma_bm_stuck"); }
        return Err("pre_dma_memory_decode");
    }
    // Stop/reset stale DMA producers while bus mastering is disabled.
    if !crate::hda::quiesce_display_controller(view) { return Err("pre_dma_quiesce"); }
    let command = sex_pdx::device_command(slot, c::BUS_MASTER as u64, 0);
    if !command.is_ok_and(|r| r.after & c::NIC_BITS == c::NIC_BITS) {
        // The PCI command API explicitly permits an error after partial
        // mutation. Clear BM even after Err or an unexpected readback.
        let _ = crate::hda::quiesce_display_controller(view);
        let cleared = sex_pdx::device_command(slot, 0, c::BUS_MASTER as u64)
            .map_err(|_| "bus_master_enable_cleanup")?;
        if cleared.after & c::BUS_MASTER != 0 { return Err("bus_master_stuck"); }
        return Err("bus_master_enable");
    }
    let irq = sex_pdx::device::at_slot(slot).is_some_and(|l| l.vectors > 0)
        && sex_pdx::device::irq_unmask(slot, 0).is_ok();
    let result = (|| {
        let mut h = crate::hda::Hda::open(view, dma, irq)?;
        let (advanced, first, last, completions) = h.qualify_silence(120);
        if !advanced { let _ = h.shutdown(); return Err("silent_lpib_stalled"); }
        let mut proof = Ga104PcmProof { silent_first: first, silent_last: last, final_lpib: last,
            irq_completions: completions, periods_submitted: 0, periods_completed: 0,
            elapsed_ms: 0, stream_control: 0, stream_status: 0, stream_errors: 0,
            pin_sense: 0, audible: false };
        if tone {
            let period = unsafe { &mut *core::ptr::addr_of_mut!(GA104_TEST_PERIOD) };
            for (frame, sample) in period.chunks_exact_mut(4).enumerate() {
                let value: i16 = if frame % 109 < 54 { 2048 } else { -2048 };
                sample[..2].copy_from_slice(&value.to_le_bytes());
                sample[2..].copy_from_slice(&value.to_le_bytes());
            }
            let started = sex_pdx::get_ticks();
            let deadline = started.saturating_add(1_500);
            let mut tokens = [0u16; crate::hda::PERIODS];
            let (mut first_token, mut flying) = (0usize, 0usize);
            while sex_pdx::get_ticks() < deadline {
                while flying < tokens.len() && h.room() {
                    let Some(token) = h.submit(period) else { break };
                    tokens[(first_token + flying) % tokens.len()] = token;
                    flying += 1;
                    proof.periods_submitted += 1;
                }
                let _ = sex_pdx::sys_wait_self_ticks(1);
                h.ack();
                while flying > 0 && h.done(tokens[first_token]) {
                    first_token = (first_token + 1) % tokens.len();
                    flying -= 1;
                    proof.periods_completed += 1;
            }
            }
            let drain = sex_pdx::get_ticks().saturating_add(500);
            while flying > 0 && sex_pdx::get_ticks() < drain {
                let _ = sex_pdx::sys_wait_self_ticks(1);
                h.ack();
                while flying > 0 && h.done(tokens[first_token]) {
                    first_token = (first_token + 1) % tokens.len();
                    flying -= 1;
                    proof.periods_completed += 1;
                }
            }
            proof.elapsed_ms = sex_pdx::get_ticks().saturating_sub(started);
            // This is only a software stream qualification; human audibility
            // still needs confirmation from the connected monitor.
            // The stream may still have queued periods at the bounded stop.
            // They are retired by shutdown; requiring an empty ring would
            // reject valid continuous playback (v291: 45 of 48 played, LG
            // tone heard). The completed count and live RUN/pin/error checks
            // below establish the diagnostic's stream progress.
            proof.audible = proof.elapsed_ms >= 1_000 && proof.periods_submitted >= 24
                && proof.periods_completed >= 24;
        }
        let (lpib, control, status, sense) = h.playback_evidence();
        proof.final_lpib = lpib;
        proof.stream_control = control;
        proof.stream_status = status;
        proof.stream_errors = h.stream_errors | (status & 0x18);
        proof.pin_sense = sense;
        proof.irq_completions = h.completions;
        proof.audible &= control & 0x2 != 0
            && proof.stream_errors == 0
            && (sense & (crate::hdmi::SENSE_PRESENT | crate::hdmi::SENSE_ELD_VALID))
                == (crate::hdmi::SENSE_PRESENT | crate::hdmi::SENSE_ELD_VALID);
        sex_pdx::serial_record!("[bell.hdmi.ga104.pcm.proof] submitted={} completed={} queued={} elapsed_ms={} lpib={} ctl={:#010x} status={:#04x} errors={:#04x} pin={:#010x} stream_qualified={}",
            proof.periods_submitted, proof.periods_completed,
            proof.periods_submitted.saturating_sub(proof.periods_completed),
            proof.elapsed_ms, proof.final_lpib, proof.stream_control,
            proof.stream_status, proof.stream_errors, proof.pin_sense, proof.audible as u8);
        let stopped = h.shutdown();
        if !stopped { return Err("stream_teardown"); }
        Ok(proof)
    })();
    let _ = sex_pdx::device::irq_mask(slot, 0);
    let quiesced = crate::hda::quiesce_display_controller(view);
    let cleared = sex_pdx::device_command(slot, 0, c::BUS_MASTER as u64).map_err(|_| "bus_master_clear")?;
    if cleared.after & c::BUS_MASTER != 0 { return Err("bus_master_stuck"); }
    if !quiesced { return Err("controller_quiesce"); }
    result
}

fn player_with(card: Card) -> Player {
    Player { card, primary_on: true, started: false, notes: [Note { hz: 0, frames: 0, volume: 0 }; NOTES],
        head: 0, len: 0, done: 0, phase: 0, pcm_head: 0, pcm_len: 0, tokens: [0; IN_FLIGHT], first: 0, flying: 0,
        period: [0; PERIOD_BYTES], played: 0, streams: [None; STREAMS], took: [[0; STREAMS]; IN_FLIGHT], hearing: false, asked: 0, heard: 0, mic_usb: false, mic_dsp: false, inputs: mixer::inputs(0, 0, 0) }
}

fn open() -> Result<Player, &'static str> {
    let info = sex_pdx::memory_region_info(v::SLOT_SOUND).map_err(|_| "no_lease")?;
    if info.rights != m::QUERY_VIEW | m::READ | m::WRITE || info.peer_pd.is_some() { return Err("lease_rights"); }
    let view = sex_pdx::memory_region_full_view(v::SLOT_SOUND, m::QUERY_VIEW | m::READ | m::WRITE).map_err(|_| "no_view")?;
    let identity = sex_pdx::device_identity(v::SLOT_SOUND).map_err(|_| "no_identity")?;
    if identity.vendor != v::VENDOR { return open_hda(view); }
    if identity.product != v::SOUND { return Err("not_sound"); }
    let layout = v::layout(v::SLOT_SOUND).map_err(|_| "no_layout")?;
    if !layout.valid(view.length) || view.dma_address.is_some() { return Err("layout"); }

    let dma_info = sex_pdx::memory_region_info(sex_pdx::SLOT_DMA_REGION).map_err(|_| "no_dma")?;
    if dma_info.region_id != v::DMA_REGION_ID || dma_info.length != v::DMA_BYTES { return Err("dma_region"); }
    let dma = sex_pdx::memory_region_full_view(sex_pdx::SLOT_DMA_REGION, dma_info.rights).map_err(|_| "no_dma_view")?;
    let pa = dma.dma_address.ok_or("no_dma_address")?;
    unsafe {
        *core::ptr::addr_of_mut!(POOL) = Pool { va: dma.virtual_address as usize, pa, used: [0; GRANULES / 64] };
        ALLOCATOR.lock().init(core::ptr::addr_of_mut!(HEAP) as *mut u8, HEAP_BYTES);
    }
    sex_pdx::device_command(v::SLOT_SOUND, c::NIC_BITS as u64, 0).map_err(|_| "command")?;

    let transport = LeaseTransport { base: view.virtual_address as usize, layout, kind: DeviceType::Sound };
    let mut card = VirtIOSound::<PoolHal, _>::new(transport).map_err(|_| "init")?;
    let stream = *card.output_streams().map_err(|_| "streams")?.first().ok_or("no_output")?;
    card.pcm_set_params(stream, (PERIOD_BYTES * IN_FLIGHT) as u32, PERIOD_BYTES as u32,
        PcmFeatures::empty(), CHANNELS, PcmFormat::S16, PcmRate::Rate48000).map_err(|_| "params")?;
    card.pcm_prepare(stream).map_err(|_| "prepare")?;
    // The microphone, if the card has one: the same format, a period per request.
    let input = card.input_streams().ok().and_then(|s| s.first().copied()).filter(|&i| {
        card.pcm_set_params(i, (PERIOD_BYTES * LISTEN_AHEAD) as u32, PERIOD_BYTES as u32,
            PcmFeatures::empty(), CHANNELS, PcmFormat::S16, PcmRate::Rate48000).is_ok() && card.pcm_prepare(i).is_ok()
    });
    sex_pdx::serial_record!("[bell.mic.card] input={}", input.map_or(-1, |i| i as i64));
    Ok(player_with(Card::Virtio { card, stream, input }))
}

/// An Intel HD Audio controller: its own DMA pool, then the codec bring-up.
fn open_hda(view: m::RegionView) -> Result<Player, &'static str> {
    if view.dma_address.is_some() { return Err("lease_dma"); }
    let dma_info = sex_pdx::memory_region_info(sex_pdx::SLOT_DMA_REGION).map_err(|_| "no_dma")?;
    if dma_info.region_id != c::HDA_DMA_REGION_ID || dma_info.length != c::HDA_DMA_BYTES { return Err("dma_region"); }
    let dma = sex_pdx::memory_region_full_view(sex_pdx::SLOT_DMA_REGION, dma_info.rights).map_err(|_| "no_dma_view")?;
    let reply = sex_pdx::device_command(v::SLOT_SOUND, c::NIC_BITS as u64, 0).map_err(|_| "command")?;
    if reply.after & c::NIC_BITS != c::NIC_BITS { return Err("command_bits"); }
    // BOOT programs one MSI/MSI-X vector when the manifest asks and the controller
    // offers one; behind VMD or without either, Bell polls as it always did.
    let lease = sex_pdx::device::at_slot(v::SLOT_SOUND).filter(|l| l.vectors > 0);
    let mut h = crate::hda::Hda::open(view, dma, lease.is_some())?;
    // Tiger Lake's built-in microphones sit on the audio DSP in the same function.
    if let Some(l) = sex_pdx::device::at_slot(v::SLOT_SOUND) {
        crate::dsp::set(crate::dsp::Dsp::open(view.virtual_address as usize, view.length as usize, l.vendor, l.device));
    }
    match lease {
        Some(l) => match sex_pdx::device::irq_unmask(v::SLOT_SOUND, 0) {
            Ok(()) => sex_pdx::serial_record!("[bell.hda.irq] mode={} vectors={} bit={} polling=0", l.mode.name(), l.vectors, l.first_bit),
            Err(e) => {
                h.poll_instead();
                sex_pdx::serial_record!("[bell.hda.irq] mode={} unmask_error={:#x} polling=1", l.mode.name(), e);
            }
        },
        None => sex_pdx::serial_record!("[bell.hda.irq] mode=none polling=1"),
    }
    sex_pdx::serial_record!("[bell.hda.ready] vendor={:#010x} dac={} pins={} periods={} period_bytes={}",
        h.vendor, h.dac, h.pins, crate::hda::PERIODS, crate::hda::PERIOD_BYTES);
    sex_pdx::serial_record!("[bell.mic.card] input={}", h.mic_inputs());
    Ok(player_with(Card::Hda(h)))
}

// ── USB sound cards ───────────────────────────────────────────────────
// A card SexUSB finds takes over playback, as headphones plugged in do; the card
// Bell had waits and comes back when it is unplugged.
static mut USB_REGION: Option<u64> = None;
static mut USB_SEEN: u32 = 0;
static mut PARKED: Option<(Card, bool)> = None;

/// The card a USB card took over from, while it waits.
fn parked() -> Option<&'static mut Card> {
    unsafe { (*core::ptr::addr_of_mut!(PARKED)).as_mut().map(|(c, _)| c) }
}

fn usb_link() -> Option<sex_pdx::usb_audio::Shared> {
    let base = unsafe { *core::ptr::addr_of!(USB_REGION) }.unwrap_or_else(|| {
        let at = sex_pdx::memory_region_full_view(sex_pdx::usb_audio::SLOT, m::QUERY_VIEW | m::READ | m::WRITE).ok()
            .filter(|v| v.length >= sex_pdx::usb_audio::BYTES && v.region_id == sex_pdx::usb_audio::REGION_ID)
            .map_or(0, |v| v.virtual_address);
        unsafe { *core::ptr::addr_of_mut!(USB_REGION) = Some(at) };
        at
    });
    (base != 0).then(|| unsafe { sex_pdx::usb_audio::Shared::at(base as *mut u8) })
}

/// Follows a USB sound card coming and going. Cheap: two loads when nothing changed.
fn usb_check() {
    let Some(link) = usb_link() else { return };
    let seen = unsafe { &mut *core::ptr::addr_of_mut!(USB_SEEN) };
    let parked = unsafe { &mut *core::ptr::addr_of_mut!(PARKED) };
    match link.card() {
        Some(c) if c.generation != *seen => {
            *seen = c.generation;
            let card = Card::Usb { link, ends: [0; IN_FLIGHT], next: 0 };
            match player() {
                None => unsafe { *core::ptr::addr_of_mut!(PLAYER) = Some(player_with(card)) },
                Some(p) => {
                    // The old card's microphone stops before it waits; Bell starts the
                    // right one again on its next turn.
                    if p.hearing && !p.mic_usb { p.card.input_run(false); p.hearing = false; p.asked = 0; }
                    let old = core::mem::replace(&mut p.card, card);
                    if !matches!(old, Card::Usb { .. }) { *parked = Some((old, p.started)); }
                    // Periods still with the old card play out there; counting starts again.
                    p.forget_flying(); p.started = false;
                }
            }
            sex_pdx::serial_record!("[bell.usb.card] vendor={:#06x} product={:#06x} uac={} generation={} parked={}",
                c.vendor, c.product, c.class, c.generation, parked.is_some() as u8);
        }
        None if *seen != 0 && player().is_some_and(|p| matches!(p.card, Card::Usb { .. })) => {
            let p = player().unwrap();
            if p.hearing && !p.mic_usb { p.card.input_run(false); p.hearing = false; p.asked = 0; }
            let back = parked.take();
            sex_pdx::serial_record!("[bell.usb.gone] generation={} back={}", *seen, back.as_ref().map_or("none", |(c, _)| c.name()));
            if let Some((card, started)) = back { p.card = card; p.started = started; }
            p.forget_flying();
            *seen = 0;
        }
        _ => {}
    }
}

pub fn present() -> bool { usb_check(); player().is_some() }

/// The machine is going to sleep or woke: the HDA codecs go to D3 and back.
pub fn device_sleep(asleep: bool) -> u32 {
    let primary = match player().map(|p| &mut p.card) { Some(Card::Hda(h)) => h.power(asleep), _ => 0 };
    primary + display_route().map_or(0, |route| route.hda.power(asleep))
}

/// Queue a note: `hz` 0 is a rest. False when there's no card or the queue is full.
pub fn tone(hz: u64, ms: u64, volume: u64) -> bool {
    usb_check();
    let Some(p) = player() else { return false };
    if hz > 20_000 || ms == 0 || ms > MAX_MS || volume > 100 || p.len == NOTES { return false; }
    let frames = (RATE as u64 * ms / 1000).max(1) as u32;
    p.notes[(p.head + p.len) % NOTES] = Note { hz: hz as u32, frames, volume: volume as u16 };
    p.len += 1;
    p.pump();
    true
}

/// Two rising notes: something needs the person now.
pub fn chime() -> bool { tone(1319, 90, 30) && tone(1760, 140, 30) }

/// Push 6 stereo 48 kHz i16 PCM frames packed in 3 u64 words (`OP_BELL_PCM`).
/// Returns true if all 6 frames fit in Bell's direct PCM FIFO.
pub fn push_pcm(words: [u64; 3]) -> bool {
    usb_check();
    let Some(p) = player() else { return false };
    let frames = sex_pdx::wav::unpack_pcm6(words);
    let ring = unsafe { &mut *core::ptr::addr_of_mut!(PCM_RING) };
    let room = PCM_RING_FRAMES - p.pcm_len;
    let take = frames.len().min(room);
    for &f in &frames[..take] {
        let tail = (p.pcm_head + p.pcm_len) % PCM_RING_FRAMES;
        ring[tail] = f;
        p.pcm_len += 1;
    }
    if p.pcm_len >= PERIOD_FRAMES && (!p.started || p.flying < IN_FLIGHT) {
        p.pump();
    }
    take == frames.len()
}

/// Notes, streams, or either HDA ring still holding sound. Reap HDMI even
/// after the primary card's last token has completed, so an idle Bell clears
/// its cyclic BDL before disarming interrupts.
pub fn busy() -> bool {
    let display_pending = display_route().filter(|r| r.wanted)
        .is_some_and(|r| r.hda.playback_pending());
    display_pending || player().is_some_and(|p| p.len > 0 || p.pcm_len > 0
        || p.flying > 0 || p.streaming() || p.hearing || p.asked > 0)
}

/// A program row says its ring has sound: play it from where Bell last took.
/// False when there's no card or the caller has no ring.
pub fn stream(caller: u32) -> bool {
    usb_check();
    let Some(p) = player() else { return false };
    let Some(k) = ring_of(p, caller) else { return false };
    let st = p.streams[k].as_mut().unwrap();
    if !st.active {
        st.active = true;
        st.start = sex_pdx::get_ticks().max(1);
        played()[k] = caller;
        *last_played() = Some(k);
        sex_pdx::serial_record!("[bell.sound.stream.open] row={} caller={} written={} taken={}",
            k, caller, st.ring.load(ring::WRITTEN), st.ring.load(ring::TAKEN));
    }
    p.pump();
    true
}

/// The caller's row, its ring taken up if Bell had not yet.
fn ring_of(p: &mut Player, caller: u32) -> Option<usize> {
    if crate::restricted::denied(caller){return None;}
    let k = ring::index_of(caller).filter(|k| *k < STREAMS)?;
    if p.streams[k].is_none() {
        match sex_pdx::sound_ring_bell(k) {
            Ok(r) => p.streams[k] = Some(Stream { ring: r, active: false, pd: caller, frac: 0, start: 0 }),
            Err(e) => { sex_pdx::serial_record!("[bell.sound.stream.denied] row={} err={}", k, e); return None; }
        }
    }
    p.streams[k].as_mut().unwrap().pd = caller;
    Some(k)
}

/// A program set or cleared `LISTEN` in its ring. Without the person's leave it hears
/// nothing and its ring says it waits.
pub fn listen(caller: u32) -> bool {
    let Some(p) = player() else { return false };
    let Some(k) = ring_of(p, caller) else { return false };
    sex_pdx::serial_record!("[bell.mic.asked] row={} caller={} listen={} allowed={}", k, caller,
        p.streams[k].unwrap().ring.load(ring::LISTEN), settings().mic[k] as u8);
    p.pump();
    true
}

/// A program ended, closed or crashed: stop its stream, whatever its ring says.
pub fn retire(pd: u32) -> bool {
    // Leave to hear the microphone lapses with the program, whether or not it ever
    // used its ring: the row is the program's PD's, and the next program there asks anew.
    let row = ring::index_of(pd).filter(|k| *k < STREAMS);
    if let Some(k) = row {
        if played()[k] == pd { played()[k] = 0; }
        if *last_played() == Some(k) { *last_played() = None; }
        if settings().mic[k] { sex_pdx::serial_record!("[bell.mic.lapsed] row={} pd={}", k, pd); }
        settings().mic[k] = false;
    }
    let Some(p) = player() else { return false };
    p.listen_pump();
    // What the microphone put in the ring is the program's alone: wipe it before the
    // row runs another program.
    if let Some(k) = row {
        if let Some(r) = p.streams[k].map(|st| st.ring).or_else(|| sex_pdx::sound_ring_bell(k).ok()) {
            if r.load(ring::HEARD) != 0 {
                unsafe { core::ptr::write_bytes(r.heard(), 0, ring::CAPTURE_FRAMES as usize) };
                sex_pdx::serial_record!("[bell.mic.wiped] row={} heard={}", k, r.load(ring::HEARD));
            }
            r.store(ring::HEARD, 0);
            r.store(ring::LISTEN, 0);
            r.store(ring::MIC, ring::MIC_OFF);
        }
    }
    let Some(st) = p.streams.iter_mut().flatten().find(|st| st.active && st.pd == pd) else { return false };
    st.active = false;
    sex_pdx::serial_record!("[bell.sound.stream.retired] pd={} taken={}", pd, st.ring.load(ring::TAKEN));
    true
}

pub fn pump() {
    usb_check();
    if let Some(p) = player() {
        let before = p.played;
        p.pump();
        if p.len == 0 && p.flying == 0 && p.played != before {
            sex_pdx::serial_record!("[bell.sound.drained] periods={}", p.played);
            let w = wakes();
            sex_pdx::serial_record!("[bell.sound.wakes] irq={} periods={} waits={} interrupts={} doorbell_waits={}",
                p.card.irq() as u8, p.played - w.periods, w.waits, w.interrupts, w.doorbell_waits);
            *w = Wakes { periods: p.played, waits: 0, interrupts: 0, doorbell_waits: 0 };
        }
    }
}

/// How often Bell slept while sound played, since the last drain: the boot log
/// shows interrupt-driven sound wakes about once a period, not once a tick.
struct Wakes { periods: u64, waits: u64, interrupts: u64, doorbell_waits: u64 }
static mut WAKES: Wakes = Wakes { periods: 0, waits: 0, interrupts: 0, doorbell_waits: 0 };
fn wakes() -> &'static mut Wakes { unsafe { &mut *core::ptr::addr_of_mut!(WAKES) } }

/// While a program without the doorbell (`ring::DOORBELL`) may still hand Bell
/// sound the card has room for, Bell looks at its ring this often (ms).
const STREAM_POLL_TICKS: u64 = 4;

/// How long Bell may sleep, in ticks, while sound plays. Call it right before the
/// wait: it arms the card's interrupt, takes the pending bit (a pending bit would end
/// every wait at once), clears the card's completion bits and feeds the card once
/// more, so a period that ends after this still interrupts the wait.
/// Without interrupts the answer is one tick, as before.
pub fn wait_ticks() -> u64 {
    let Some(p) = player() else { return 1 };
    let display_irq = display_route().is_some_and(|r| r.wanted && r.hda.interrupts());
    if !p.card.irq() && !display_irq { return 1; }
    p.card.arm(true);
    if let Some(route) = display_route().filter(|r| r.wanted) { route.hda.arm(true); }
    let w = wakes();
    if sex_pdx::device::irq_take() != 0 { w.interrupts += 1; }
    p.card.ack();
    if let Some(route) = display_route() { route.hda.ack(); }
    w.waits += 1;
    pump();
    let (Some(p), w) = (player(), wakes()) else { return 1 };
    let more = p.streaming() && p.flying < IN_FLIGHT && p.card.room();
    if !more { return sex_pdx::SELF_WAIT_MAX_TICKS; }
    // The card has room and streams are open: ask each program to ring when it
    // writes. Set WAKE first, then look at WRITTEN once more; the program stores
    // WRITTEN first, then reads WAKE, so a write in between is never missed.
    let mut seen = [0u64; STREAMS];
    let mut doorbells = true;
    for (k, st) in p.streams.iter().enumerate() {
        let Some(st) = st.as_ref().filter(|st| st.active && st.ring.load(ring::PAUSED) == 0) else { continue };
        if st.ring.load(ring::DOORBELL) != 1 { doorbells = false; continue; }
        seen[k] = st.ring.load(ring::WRITTEN);
        st.ring.store(ring::WAKE, 1);
    }
    if !doorbells { return STREAM_POLL_TICKS; }
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    let moved = p.streams.iter().enumerate().any(|(k, st)| st.as_ref()
        .is_some_and(|st| st.active && st.ring.load(ring::PAUSED) == 0 && st.ring.load(ring::WRITTEN) != seen[k]));
    if moved { 1 } else { w.doorbell_waits += 1; sex_pdx::SELF_WAIT_MAX_TICKS }
}

/// Before Bell blocks for a message with nothing playing: the card stops
/// interrupting, so an idle Bell is never woken by the silent stream.
pub fn quiet() {
    let Some(p) = player() else { return };
    let display_irq = display_route().is_some_and(|r| r.hda.interrupts());
    if !p.card.irq() && !display_irq { return; }
    p.card.arm(false);
    if let Some(route) = display_route() { route.hda.arm(false); }
    let _ = sex_pdx::device::irq_take();
    p.card.ack();
    if let Some(route) = display_route() { route.hda.ack(); }
}

/// Carries out a mixer request (`sound_mixer`) from a caller Bell has already let ask.
/// `write` is false for readers such as SilkBar.
pub fn mixer_request(action: u64, a: u64, b: u64, write: bool) -> u64 {
    let m = settings();
    let state = |m: &Mixer| mixer::state_with_mic(m.master, m.muted, present(), m.mic_volume, m.mic_muted);
    let row = |m: &Mixer, k: usize| {
        let (playing, asked, pd, listening) = player().and_then(|p| p.streams[k].as_ref()).filter(|st|!crate::restricted::denied(st.pd))
            .map_or((false, 0, 0, false), |st| (st.active, st.ring.load(ring::VOLUME).min(100) as u8, st.pd, st.ring.load(ring::MIC) == ring::MIC_ON));
        mixer::Stream { volume: m.rows[k], muted: m.rows_muted[k], playing, asked, pd, mic_allowed: m.mic[k], listening }.word()
    };
    let reply = match action {
        mixer::STATE => state(m),
        mixer::STREAM if (a as usize) < STREAMS => row(m, a as usize),
        mixer::OUTPUTS => match player() { Some(p) => p.outputs(), None => mixer::outputs(0, &[]) },
        mixer::LAST_PLAYER => {
            let focused = ring::index_of(a as u32).filter(|k| *k < STREAMS && a != 0 && played()[*k] == a as u32);
            let Some(k) = focused.or(*last_played()) else { return mixer::REFUSED };
            sex_pdx::serial_record!("[bell.mixer.player] focused={} row={} pd={}", a, k, played()[k]);
            return row(m, k);
        }
        mixer::INPUTS => player().map_or(mixer::inputs(0, 0, m.input), |p| p.inputs),
        mixer::STREAMING => mixer::STREAMING_TAG | player().is_some_and(|p| p.streaming()) as u64,
        _ if !write => return mixer::REFUSED,
        mixer::SET_MASTER if a <= 100 => {
            m.master = a as u8;
            if m.master == 0 { if let Some(p) = player() { p.silence_outputs(); } }
            state(m)
        }
        mixer::MUTE_MASTER if a <= 2 => {
            m.muted = if a == 2 { !m.muted } else { a == 1 };
            if m.muted { if let Some(p) = player() { p.silence_outputs(); } }
            state(m)
        }
        mixer::STEP_MASTER => {
            m.master = (m.master as i64 + a as i64).clamp(0, 100) as u8;
            m.muted = false;
            if m.master == 0 { if let Some(p) = player() { p.silence_outputs(); } }
            state(m)
        }
        mixer::MUTE_MIC if a <= 2 => { m.mic_muted = if a == 2 { !m.mic_muted } else { a == 1 }; state(m) }
        mixer::STEP_MIC => {
            m.mic_volume = (m.mic_volume as i64 + a as i64).clamp(0, 100) as u8;
            state(m)
        }
        mixer::SET_MIC if a <= 100 => { m.mic_volume = a as u8; state(m) }
        mixer::SET_STREAM if (a as usize) < STREAMS && b & 0xFF <= 100 => {
            m.rows[a as usize] = b as u8;
            m.rows_muted[a as usize] = b & mixer::MUTED != 0;
            row(m, a as usize)
        }
        mixer::SET_OUTPUTS => {
            let Some(p) = player() else { return mixer::REFUSED };
            if !p.select_outputs(a) { return mixer::REFUSED; }
            sex_pdx::serial_record!("[bell.outputs] on={:#x}", a);
            p.outputs()
        }
        mixer::SET_INPUT if a < mixer::INPUT_KINDS as u64 => {
            m.input = a as u8;
            sex_pdx::serial_record!("[bell.mic.choose] input={}", mixer::input_name(m.input));
            match player() {
                Some(p) => { p.pump(); p.inputs }
                None => mixer::inputs(0, 0, m.input),
            }
        }
        mixer::MICROPHONE if (a as usize) < STREAMS && b <= 1 => {
            if crate::restricted::row_denied(a as usize){return mixer::REFUSED;}
            m.mic[a as usize] = b == 1;
            sex_pdx::serial_record!("[bell.mic.leave] row={} allowed={}", a, b);
            if let Some(p) = player() { p.pump(); }
            row(settings(), a as usize)
        }
        _ => return mixer::REFUSED,
    };
    bt_publish();
    sex_pdx::serial_record!("[bell.mixer] action={} master={} muted={} mic={} mic_muted={} reply={:#x}", action, m.master, m.muted as u8, m.mic_volume, m.mic_muted as u8, reply);
    reply
}

/// A short tick at the current loudness, so the person hears where a volume key put it.
/// Played after the reply, so the card's work never comes between request and answer.
pub fn tick() { tone(988, 45, 40); }

/// Stop every periodic ring access before the provider wipes the whole grant.
/// This also works without an audio card; backing exists independently of Player.
pub fn quarantine(pd:u32) {
    let _=retire(pd);
    if let (Some(index),Some(p))=(ring::index_of(pd),player()) {
        if index<STREAMS {p.streams[index]=None;for period in &mut p.took{period[index]=0;}}
    }
}
