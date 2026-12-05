// SPDX-License-Identifier: GPL-3.0-only
//! Cufflinks: SexOS's Bluetooth host stack, a ring-3 server (no BlueZ, no Linux bridge).
//!
//! SexUSB carries HCI packets to and from the controller through the `sex_pdx::bt_hci`
//! region; this server runs `sex_bt` on them: Intel firmware load (from the firmware
//! pack region when BOOT grants one), controller bring-up, discovery and pairing.
//!
//! Boot log: `[cufflinks.start]`, `[cufflinks.transport]`, `[cufflinks.controller]`,
//! `[cufflinks.firmware] ...`, `[cufflinks.ready] addr=...`, `[cufflinks.bonds] ...`,
//! `[cufflinks.device] addr=... name=... rssi=...`, `[cufflinks.pair] ...`,
//! `[cufflinks.hid] addr=... keyboard=1 pointer=0 ...`.
//!
//! W2: keyboards and mice (classic HID boot protocol, HID over GATT) send their input
//! through the region's HID mailbox to SexUSB, which hands it to Input with USB's own.
//! Bonds are kept by Files (`store.rs`); who may pair is decided in `pairing.rs`.
//!
//! W2b: the Shell's Bluetooth panel (`ui.rs`, `sex_pdx::bt_ui`) lists devices, starts
//! pairing and asks the user to confirm numeric comparisons.
//!
//! W3: headphones (A2DP Source, SBC): Bell's mix comes through the `bt_audio` region
//! shared with Bell and goes to the headset (`audio.rs`).
//!
//! W3b: the headset's buttons and volume (AVRCP): its buttons go through the HID
//! mailbox as media keys, its absolute volume follows Bell's master volume both ways
//! (`remote.rs`).
//!
//! On/off: the Shell keeps the person's choice (F9, the panel's switch, the
//! `bluetooth.on` setting) as a level in the panel region. Off drops every link, stops
//! scanning and resets the controller, which then sits idle with its firmware kept;
//! on brings it up again with bonds reloaded (`[cufflinks.power] off=1|0`).
//!
//! BOOT starts it as domain `bt_hci::CUFFLINKS_PD` (Senses organ) with the HCI region
//! shared with SexUSB, the firmware pack and a route to Files. With no controller it
//! logs `[cufflinks.idle] controller=none` and sleeps in `sys_wait_self` until SexUSB
//! sends `bt_hci::OP_LINK`: an idle Cufflinks takes no CPU.
#![no_std]
#![no_main]
extern crate alloc;

mod audio;
mod pairing;
#[allow(dead_code)]
mod reconnect;
mod remote;
mod store;
mod ui;
mod voice;

use alloc::boxed::Box;
use sex_bt::hci::{self, Addr, Event};
use sex_bt::avrcp::Key;
use sex_bt::hid::Input;
use sex_bt::host::{Host, Note};
use sex_bt::intel::{self, Loader, Outcome};
use sex_bt::report::Transport;
use sex_pdx::bt_hci::{self, HidInput, Shared};
use sex_pdx::bt_ui::{self as u, Command};
use pairing::{Answer, Pending, Requests};
use sex_pdx::memory_region::{QUERY_VIEW, READ, WRITE};
use sex_pdx::serial_record as log;

const HEAP_BYTES: usize = 1024 * 1024;
#[repr(align(4096))]
#[allow(dead_code)]
struct HeapBytes([u8; HEAP_BYTES]);
static mut HEAP: HeapBytes = HeapBytes([0; HEAP_BYTES]);
#[global_allocator]
static ALLOCATOR: linked_list_allocator::LockedHeap = linked_list_allocator::LockedHeap::empty();

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    log!("[cufflinks.panic] {}", info);
    park()
}

/// Sleep for good: only messages wake us, and each is answered.
fn park() -> ! { loop { serve(); sex_pdx::sys_wait_self(); } }

/// Answer what arrived: SexUSB's link notes (the link itself is read from the region).
fn serve() {
    while let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
        if m.type_id <= 1 { continue; }
        let _ = sex_pdx::pdx_reply(m.caller_pd, if m.type_id == bt_hci::OP_LINK { 0 } else { u64::MAX });
    }
}

/// Random bytes for keys and nonces: RDRAND, mixed with the time stamp counter when the
/// CPU has none. (W2: take the system entropy grant instead.)
fn random(out: &mut [u8]) {
    for chunk in out.chunks_mut(8) {
        let mut v: u64 = 0;
        let mut ok: u8 = 0;
        for _ in 0..10 {
            unsafe { core::arch::asm!("rdrand {v}", "setc {ok}", v = out(reg) v, ok = out(reg_byte) ok); }
            if ok != 0 { break; }
        }
        if ok == 0 {
            let t = unsafe { core::arch::x86_64::_rdtsc() };
            v ^= t.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29);
        }
        chunk.copy_from_slice(&v.to_le_bytes()[..chunk.len()]);
    }
}

/// The firmware pack, if BOOT granted it.
fn firmware_pack() -> Option<&'static [u8]> {
    let v = sex_pdx::memory_region_full_view(bt_hci::FIRMWARE_SLOT, QUERY_VIEW | READ).ok()?;
    if v.virtual_address == 0 || v.length == 0 { return None; }
    Some(unsafe { core::slice::from_raw_parts(v.virtual_address as *const u8, v.length as usize) })
}

fn send(ring: &Shared, packet: &[u8], bulk: bool) {
    let mut p = alloc::vec::Vec::from(packet);
    if bulk && p.first() == Some(&hci::COMMAND) { p[0] = bt_hci::COMMAND_BULK; }
    // A packet the ring can never take would wait forever: drop it (the host caps ACL
    // data at sex_bt::host::MAX_ACL_DATA, so this is only a guard).
    if p.len() < 2 || p.len() > bt_hci::MAX_PACKET { return; }
    while !ring.tx_push(&p) { let _ = sex_pdx::sys_wait_self_ticks(1); }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    unsafe { ALLOCATOR.lock().init(core::ptr::addr_of_mut!(HEAP) as *mut u8, HEAP_BYTES); }
    log!("[cufflinks.start]");
    let view = sex_pdx::memory_region_full_view(bt_hci::SLOT, QUERY_VIEW | READ | WRITE).ok()
        .filter(|v| v.length >= bt_hci::BYTES && v.virtual_address != 0);
    let Some(view) = view else {
        log!("[cufflinks.transport] missing=bt_hci slot={} region={:#x}", bt_hci::SLOT, bt_hci::REGION_ID);
        park();
    };
    let ring = unsafe { Shared::at(view.virtual_address as *mut u8) };
    log!("[cufflinks.transport] ok=1 slot={}", bt_hci::SLOT);
    audio::Audio::probe();
    let mut desk = ui::Desk::probe();
    let mut failed: Option<u32> = None;
    // A controller whose firmware is not in the pack: not asked again until SexUSB
    // reports it anew (replugged or reset), or this loop floods the log (x17: 800
    // lines a few seconds, pushing everything else out of the kept log).
    let mut no_firmware: Option<u32> = None;
    let mut packet = [0u8; bt_hci::MAX_PACKET];
    loop {
        // Wait for SexUSB to report a controller: it sends OP_LINK when one comes.
        let mut idle = false;
        let ((vendor, product), generation) = loop {
            serve();
            if let Some(l) = ring.link().filter(|l| no_firmware != Some(l.1)) { break l; }
            if !idle { log!("[cufflinks.idle] controller=none"); idle = true; }
            sex_pdx::sys_wait_self();
        };
        let name = intel::part(vendor, product).map(|p| p.name).unwrap_or("unknown");
        log!("[cufflinks.controller] vendor={:#06x} product={:#06x} part=\"{}\"", vendor, product, name);
        // A controller that failed stays "failed" in the panel while it retries.
        if failed != Some(generation) { desk.phase(u::STARTING); }
        if vendor == intel::INTEL_VENDOR && !load_intel_firmware(&ring, generation, &mut packet, &mut no_firmware) {
            failed = still(&ring, generation).then_some(generation);
            desk.phase(if failed.is_some() { u::FAILED } else { u::NO_CONTROLLER });
            continue;
        }
        loop {
            // Off: the controller stays reset and idle until the person turns it on.
            if desk.wants_off() {
                desk.phase(u::OFF);
                log!("[cufflinks.power] off=1 state=idle");
                while still(&ring, generation) && desk.wants_off() {
                    serve();
                    // Nothing to command while off: a stale Pair must not run later.
                    while desk.command().is_some() {}
                    // The region has no route to us: look four times a second.
                    let _ = sex_pdx::sys_wait_self_ticks(250);
                }
                if !still(&ring, generation) { break; }
                log!("[cufflinks.power] off=0");
                desk.phase(u::STARTING);
            }
            if run_host(&ring, generation, &mut packet, &mut desk) != End::Off { break; }
        }
        failed = still(&ring, generation).then_some(generation);
        desk.phase(if failed.is_some() { u::FAILED } else { u::NO_CONTROLLER });
    }
}

/// Why a host session ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End { Gone, Off }

/// HCI Reset: stops inquiry, scans and advertising; the controller keeps its firmware.
const HCI_RESET: [u8; 4] = [hci::COMMAND, 0x03, 0x0C, 0x00];
/// How long links get to go before the reset anyway (ticks, ms).
const OFF_GRACE: u64 = 1_500;

fn still(ring: &Shared, generation: u32) -> bool { ring.link().is_some_and(|l| l.1 == generation) }

/// Load Intel firmware. False: the controller left or the load failed.
fn load_intel_firmware(ring: &Shared, generation: u32, packet: &mut [u8], no_firmware: &mut Option<u32>) -> bool {
    let mut l = Loader::new();
    let mut idle = 0u32;
    while still(ring, generation) {
        if let Some((sfi, ddc)) = l.wants_firmware() {
            let pack = firmware_pack();
            let Some(file) = pack.and_then(|p| sex_bt::pack::find(p, &sfi)) else {
                log!("[cufflinks.firmware] missing={} pack={} retry=replug", sfi, pack.is_some() as u8);
                *no_firmware = Some(generation);
                return false;
            };
            let ddc_file = pack.and_then(|p| sex_bt::pack::find(p, &ddc));
            log!("[cufflinks.firmware] file={} bytes={} ddc={}", sfi, file.len(), ddc_file.is_some() as u8);
            if let Err(e) = l.provide(file, ddc_file) { log!("[cufflinks.firmware] failed={:?}", e); return false; }
        }
        if let Some(o) = l.next() { send(ring, &o.packet, o.bulk); }
        let mut moved = false;
        while let Some(n) = ring.rx_pop(packet) {
            moved = true;
            let p = intel::bootloader_event(&packet[..n]).unwrap_or_else(|| packet[..n].to_vec());
            let Some(e) = hci::parse_event(&p) else { continue };
            if let Err(err) = l.on_event(&e) { log!("[cufflinks.firmware] failed={:?}", err); return false; }
            if let (Some(v), true) = (l.version, matches!(e, Event::CommandComplete { opcode: intel::OP_READ_VERSION, .. })) {
                log!("[cufflinks.firmware] variant={:#04x} bootloader={} file={}", v.hw_variant(), v.bootloader() as u8,
                    v.firmware_base().unwrap_or_default());
            }
        }
        match l.outcome() {
            Some(Outcome::AlreadyRunning) => { log!("[cufflinks.firmware] state=operational loaded=0"); return true; }
            Some(Outcome::Loaded) => { log!("[cufflinks.firmware] state=operational loaded=1 boot={:#x} fragments={}", l.boot_addr(), l.sent_fragments); return true; }
            None => {}
        }
        if moved { idle = 0; } else {
            idle += 1;
            // The controller verifies the image and reboots; give it about five seconds.
            if idle > 5000 { log!("[cufflinks.firmware] failed=timeout"); return false; }
            let _ = sex_pdx::sys_wait_self_ticks(1);
        }
    }
    false
}

/// The HID devices connected now: connection handle -> the small device number SexUSB
/// keys their held keys by.
struct HidDevices { slots: [Option<u16>; 8] }

impl HidDevices {
    fn id(&self, handle: u16) -> Option<u8> { self.slots.iter().position(|s| *s == Some(handle)).map(|i| i as u8 + 1) }
    fn add(&mut self, handle: u16) -> Option<u8> {
        if let Some(id) = self.id(handle) { return Some(id); }
        let at = self.slots.iter().position(|s| s.is_none())?;
        self.slots[at] = Some(handle);
        Some(at as u8 + 1)
    }
    fn remove(&mut self, handle: u16) -> Option<u8> {
        let id = self.id(handle)?;
        self.slots[id as usize - 1] = None;
        Some(id)
    }
    fn count(&self) -> u32 { self.slots.iter().filter(|s| s.is_some()).count() as u32 }
}

/// A headset's AVRCP buttons count as one more keyboard, numbered apart from a HID
/// device on the same link (handles are 12 bits).
const REMOTE_DEVICE: u16 = 0x8000;

fn usage(key: Key) -> u8 {
    match key {
        Key::PlayPause => remote::PLAY_PAUSE, Key::Stop => remote::STOP, Key::Next => remote::NEXT, Key::Previous => remote::PREVIOUS,
        Key::VolumeUp => remote::VOLUME_UP, Key::VolumeDown => remote::VOLUME_DOWN, Key::Mute => remote::MUTE,
    }
}

/// Carry out what `remote.rs` decided for the headset on `handle`.
fn remote_do(ring: &Shared, h: &mut Host, hid: &HidDevices, handle: u16, d: Option<remote::Do>) {
    let Some(d) = d else { return };
    let device = hid.id(handle | REMOTE_DEVICE);
    match d {
        remote::Do::Keys(keys) => if let Some(device) = device { push_input(ring, HidInput::Keys { device, modifiers: 0, keys }); },
        remote::Do::Tap(u) => if let Some(device) = device {
            log!("[cufflinks.remote.volume] handle={:#06x} key={:#04x}", handle, u);
            push_input(ring, HidInput::Keys { device, modifiers: 0, keys: u as u64 });
            push_input(ring, HidInput::Keys { device, modifiers: 0, keys: 0 });
        },
        remote::Do::SetVolume(v) => { log!("[cufflinks.remote.volume] handle={:#06x} set={}", handle, v); h.set_remote_volume(handle, v); }
    }
}

/// The headset's AVRCP went (or its link): let go of its keys and its device number.
fn remote_gone(ring: &Shared, hid: &mut HidDevices, buttons: &mut remote::Remote, handle: u16) {
    buttons.gone(handle);
    if let Some(device) = hid.remove(handle | REMOTE_DEVICE) {
        push_input(ring, HidInput::Gone { device });
        ring.set_hid_links(hid.count());
    }
}

fn push_input(ring: &Shared, input: HidInput) {
    // SexUSB drains the mailbox every pass while HID links are up; wait briefly if full.
    for _ in 0..100 { if ring.hid_push(input) { return; } let _ = sex_pdx::sys_wait_self_ticks(1); }
    log!("[cufflinks.hid.dropped]");
}

/// The address a device is listed under: a bonded LE device's bond address (it may
/// advertise from a new private address each time), otherwise the one it used.
fn canon(h: &Host, addr: Addr) -> Addr { h.bonds.le_for(&addr).map(|b| b.addr).unwrap_or(addr) }

/// Longest a reconnect page may stay unanswered before it counts as failed (ms).
const RECONNECT_PAGE_MS: u64 = 15_000;

/// Map a Bluetooth panel device kind to a `reconnect::DeviceClass`.
fn reconnect_class(kind: u8) -> reconnect::DeviceClass {
    match kind {
        u::HEADPHONES => reconnect::DeviceClass::AudioHeadphones,
        u::KEYBOARD | u::INPUT => reconnect::DeviceClass::Keyboard,
        u::MOUSE => reconnect::DeviceClass::Mouse,
        _ => reconnect::DeviceClass::Other,
    }
}

/// The panel's PAIRED marks follow the bonds (paired, forgotten, unplugged).
fn sync_bonds(h: &Host, desk: &mut ui::Desk) {
    let mut changed = false;
    let mut bonded: alloc::vec::Vec<(Addr, bool)> = h.bonds.le.iter().map(|b| (b.addr, true)).collect();
    bonded.extend(h.bonds.classic.iter().map(|b| (b.addr, false)));
    let listed: alloc::vec::Vec<[u8; 6]> = desk.snap.devices().iter().map(|d| d.addr).collect();
    for a in listed { changed |= desk.snap.set(&a, u::PAIRED, bonded.iter().any(|b| b.0 .0 == a)); }
    for (a, le) in bonded {
        if desk.snap.find(&a.0).is_none() { changed |= desk.snap.put(a.0, u::OTHER, None, None, le); }
        changed |= desk.snap.set(&a.0, u::PAIRED, true);
    }
    desk.changed(changed);
}

fn run_host(ring: &Shared, generation: u32, packet: &mut [u8], desk: &mut ui::Desk) -> End {
    let mut wink_last = ([0u8; 20], 0u64);
    let mut h = Host::new(Box::new(random));
    let mut policy = pairing::Policy::new(0, 1);
    let mut tried: alloc::vec::Vec<Addr> = alloc::vec::Vec::new();
    let mut hid = HidDevices { slots: [None; 8] };
    // Open links (handle -> the address they are listed under), for the panel.
    let mut links: alloc::vec::Vec<(u16, Addr)> = alloc::vec::Vec::new();
    // The comparison shown in the panel, and the devices the user asked to pair.
    let mut pending: Option<Pending> = None;
    let mut requests = Requests::new();
    ring.set_hid_links(0);
    let mut sound = audio::Audio::new();
    let mut buttons = remote::Remote::new();
    let mut mic = voice::Voice::new();
    let mut reconnect = reconnect::ReconnectManager::new();
    // The classic page a reconnect started, and when; it ends in Connected or
    // ConnectFailed, or in a refused CREATE_CONNECTION, or times out.
    let mut reconnect_paging: Option<([u8; 6], u64)> = None;
    ring.set_sco_wanted(0);
    // Whether the headset applies the master volume itself, as last told to Bell.
    let mut headset_volume = false;
    // Classic links from bonded devices that may be headsets: if one opens AVDTP but
    // sets no stream up within two seconds, we do (handle, since).
    // (handle, since, signaling open): the 2 s setup window starts when AVDTP signaling opens.
    let mut quiet: alloc::vec::Vec<(u16, u64, bool)> = alloc::vec::Vec::new();
    // Turning off: since when, once every link was asked to go.
    let mut stopping: Option<u64> = None;
    let mut end = End::Gone;
    while still(ring, generation) {
        let mut moved = false;
        let now = sex_pdx::get_ticks();
        if stopping.is_none() && desk.wants_off() {
            log!("[cufflinks.power] off=1 links={}", links.len());
            for l in links.iter() { h.disconnect(l.0); }
            h.stop_scan();
            desk.scan_until = 0;
            stopping = Some(now);
            moved = true;
        }
        if let Some(since) = stopping {
            if (links.is_empty() && h.commands_idle()) || now.saturating_sub(since) >= OFF_GRACE {
                // The disconnects (queued in the host) go out before the reset.
                while let Some(p) = h.poll() { send(ring, &p, false); }
                send(ring, &HCI_RESET, false);
                log!("[cufflinks.power] off=1 reset=1 waited_ms={} links_left={}", now.saturating_sub(since), links.len());
                end = End::Off;
                break;
            }
        }
        // What the user asked for in the panel (only once the controller is ready).
        while let Some(c) = (h.ready() && stopping.is_none()).then(|| desk.command()).flatten() {
            moved = true;
            match c {
                Command::Scan(true) => {
                    h.scan(8);
                    desk.scan_until = now + 8 * 1280 + 500;
                    log!("[cufflinks.ui.scan] on=1");
                }
                Command::Scan(false) => {
                    // Discovery stops; the LE scan that brings bonded devices back stays.
                    h.stop_scan();
                    h.restart_le_scan();
                    desk.scan_until = 0;
                    log!("[cufflinks.ui.scan] on=0");
                }
                Command::Pair(a) => {
                    let Some(f) = h.devices().iter().find(|f| f.addr.0 == a || canon(&h, f.addr).0 == a).cloned() else {
                        log!("[cufflinks.ui.pair] addr={} found=0", Addr(a));
                        desk.outcome(a, false, u::REASON_NOT_FOUND);
                        continue;
                    };
                    let audio = Host::is_audio(&f) && f.transport == Transport::Classic;
                    if !audio && !Host::is_hid(&f) {
                        log!("[cufflinks.ui.pair] addr={} supported=0", f.addr);
                        desk.outcome(a, false, u::REASON_UNSUPPORTED);
                        continue;
                    }
                    log!("[cufflinks.ui.pair] addr={} name=\"{}\" audio={} user=1", f.addr, f.name.as_deref().unwrap_or(""), audio as u8);
                    if !tried.contains(&f.addr) { tried.push(f.addr); }
                    requests.add(a, now);
                    if !desk.snap.find(&a).is_some_and(|d| d.has(u::CONNECTED)) { desk.set(&a, u::PAIRING, true); }
                    if audio { h.connect_audio(&f); } else { h.connect_hid(&f); }
                }
                Command::Forget(a) => {
                    log!("[cufflinks.ui.forget] addr={}", Addr(a));
                    h.forget(Addr(a));
                    reconnect.remove(&a);
                    requests.done(&a);
                    tried.retain(|t| t.0 != a && canon(&h, *t).0 != a);
                    desk.set(&a, u::PAIRED | u::CONNECTED | u::IN_USE | u::PAIRING, false);
                }
                Command::Confirm { ticket, yes } => match pending {
                    Some(p) if p.answers(ticket) => {
                        if yes { log!("[cufflinks.pair] addr={} compare={:06} accepted=user", Addr(p.addr), p.value); }
                        else { log!("[cufflinks.pair] addr={} compare={:06} accepted=0 reason=user", Addr(p.addr), p.value); }
                        h.confirm(p.handle, yes);
                        pending = None;
                        desk.settle();
                    }
                    _ => log!("[cufflinks.pair] ticket={} stale=1", ticket),
                },
            }
        }
        while let Some(p) = h.poll() { send(ring, &p, false); moved = true; }
        while let Some(n) = ring.rx_pop(packet) { h.on_packet(&packet[..n]); moved = true; }
        while let Some(n) = h.note() {
            moved = true;
            match n {
                Note::Ready(i) => {
                    log!("[cufflinks.ready] addr={} hci={} lmp_subversion={:#06x} manufacturer={} le={} ssp={} ext_scan={}",
                        i.addr, i.hci_version, i.lmp_subversion, i.manufacturer, i.le() as u8, i.ssp() as u8, i.le_extended_advertising() as u8);
                    h.set_bonds(store::load());
                    policy = pairing::Policy::new(now, h.bonds.len());
                    log!("[cufflinks.pairing] bonds={} window_s={} prompt={}", h.bonds.len(), policy.window_seconds(now), desk.prompt() as u8);
                    desk.phase(u::READY);
                    sync_bonds(&h, desk);
                    for b in h.bonds.classic.iter() {
                        let cls = desk.snap.find(&b.addr.0).map_or(reconnect::DeviceClass::Other, |d| reconnect_class(d.kind));
                        reconnect.register_paired(b.addr.0, cls, false, now);
                    }
                    // LE bonds are not listed: the host connects them back itself when
                    // their advert is seen (sex_bt::host `found`), which needs no page.
                    let armed = reconnect.on_wake(now);
                    if armed > 0 { log!("[cufflinks.reconnect.wake] armed={}", armed); }
                    h.scan(8);
                    desk.scan_until = now + 8 * 1280 + 500;
                }
                Note::Hybrid(advert) => {
                    // The phone repeats it many times a second: Files hears each one once,
                    // or again after a second.
                    if wink_last.0 != advert || now.saturating_sub(wink_last.1) > 1000 {
                        wink_last = (advert, now);
                        store::wink_advert(&advert);
                        log!("[cufflinks.wink] advert=1");
                    }
                }
                Note::Device(f) => {
                    log!("[cufflinks.device] addr={} type={} name=\"{}\" rssi={} class={:#08x} appearance={:#06x}",
                        f.addr, if f.transport == Transport::Le { "le" } else { "classic" }, f.name.as_deref().unwrap_or(""),
                        f.rssi.unwrap_or(127), f.class.unwrap_or(0), f.appearance.unwrap_or(0));
                    let listed = canon(&h, f.addr);
                    let kind = u::kind_of(f.class, f.appearance);
                    desk.put(listed.0, kind, f.name.as_deref().map(str::as_bytes), f.rssi, f.transport == Transport::Le);
                    reconnect.set_class(&listed.0, reconnect_class(kind));
                    // A new device: the user pairs it from the panel; without a panel,
                    // only inside the first-setup window (see pairing.rs).
                    let new = h.bonds.le_for(&f.addr).is_none() && h.bonds.classic_for(&f.addr).is_none();
                    let prompt = desk.prompt();
                    let why = if prompt { "panel" } else { "no_prompt" };
                    if new && Host::is_audio(&f) && f.transport == Transport::Classic && !tried.contains(&f.addr) {
                        tried.push(f.addr);
                        if policy.connect_new(now, prompt) {
                            log!("[cufflinks.audio.connect] addr={} name=\"{}\" window=1", f.addr, f.name.as_deref().unwrap_or(""));
                            h.connect_audio(&f);
                        } else {
                            log!("[cufflinks.audio.skip] addr={} reason={}", f.addr, why);
                        }
                    }
                    if new && Host::is_hid(&f) && f.connectable && !tried.contains(&f.addr) {
                        tried.push(f.addr);
                        if policy.connect_new(now, prompt) {
                            log!("[cufflinks.hid.connect] addr={} name=\"{}\" window=1", f.addr, f.name.as_deref().unwrap_or(""));
                            h.connect_hid(&f);
                        } else {
                            log!("[cufflinks.hid.skip] addr={} reason={}", f.addr, why);
                        }
                    }
                }
                Note::Connected { handle, addr, le } => {
                    log!("[cufflinks.connected] handle={:#06x} addr={} le={}", handle, addr, le as u8);
                    if !le { quiet.push((handle, now, false)); }
                    let listed = canon(&h, addr);
                    links.retain(|l| l.0 != handle);
                    links.push((handle, listed));
                    if desk.snap.find(&listed.0).is_none() { desk.put(listed.0, u::OTHER, None, None, le); }
                    desk.set(&listed.0, u::CONNECTED, true);
                    reconnect.on_connected(listed.0, now);
                    if reconnect_paging.is_some_and(|p| p.0 == listed.0) { reconnect_paging = None; }
                }
                Note::ConnectFailed { addr, status } => {
                    log!("[cufflinks.connect.failed] addr={} status={:#04x}", addr, status);
                    let listed = canon(&h, addr);
                    desk.set(&listed.0, u::PAIRING, false);
                    reconnect.on_connect_failed(listed.0, now);
                    if reconnect_paging.is_some_and(|p| p.0 == listed.0) { reconnect_paging = None; }
                    if requests.done(&listed.0) { desk.outcome(listed.0, false, status); }
                }
                Note::Disconnected { handle, reason } => {
                    log!("[cufflinks.disconnected] handle={:#06x} reason={:#04x}", handle, reason);
                    sound.gone(handle);
                    mic.gone(ring, handle);
                    remote_gone(ring, &mut hid, &mut buttons, handle);
                    quiet.retain(|q| q.0 != handle);
                    if let Some(at) = links.iter().position(|l| l.0 == handle) {
                        let a = links.remove(at).1;
                        desk.set(&a.0, u::CONNECTED | u::IN_USE | u::PAIRING, false);
                        reconnect.on_disconnect(a.0, now);
                        if requests.done(&a.0) { desk.outcome(a.0, false, reason); }
                    }
                    if pending.is_some_and(|p| p.handle == handle) { pending = None; desk.settle(); }
                    if let Some(device) = hid.remove(handle) {
                        push_input(ring, HidInput::Gone { device });
                        ring.set_hid_links(hid.count());
                        // Look for it again: a bonded device reconnects when it advertises.
                        h.restart_le_scan();
                    }
                }
                Note::Compare { handle, addr, value } => {
                    let prompt = desk.prompt();
                    let mut answer = policy.compare(now, prompt);
                    if answer == Answer::Ask {
                        let listed = canon(&h, addr);
                        if desk.snap.find(&listed.0).is_none() { desk.put(listed.0, u::OTHER, None, None, false); }
                        if pending.is_some() {
                            // One question at a time: a second device asking now is refused.
                            log!("[cufflinks.pair] addr={} compare={:06} accepted=0 reason=busy", addr, value);
                            h.confirm(handle, false);
                            continue;
                        }
                        match desk.ask(listed.0, value) {
                            Some(ticket) => {
                                log!("[cufflinks.pair] addr={} compare={:06} asked=1 ticket={} requested={}", addr, value, ticket, requests.waiting(&listed.0) as u8);
                                pending = Some(Pending { handle, addr: listed.0, value, ticket, since: now });
                                continue;
                            }
                            // The Shell did not answer the wake: fall back.
                            None => answer = policy.compare(now, false),
                        }
                    }
                    let yes = answer == Answer::Accept;
                    if yes { log!("[cufflinks.pair] addr={} compare={:06} accepted=auto window=1", addr, value); }
                    else { log!("[cufflinks.pair] addr={} compare={:06} accepted=0 reason=no_prompt", addr, value); }
                    h.confirm(handle, yes);
                }
                Note::Paired { addr, le } => {
                    log!("[cufflinks.pair] addr={} le={} paired=1", addr, le as u8);
                    let listed = canon(&h, addr);
                    requests.done(&listed.0);
                    if pending.is_some_and(|p| p.addr == listed.0) { pending = None; desk.settle(); }
                    desk.set(&listed.0, u::PAIRED, true);
                    let cls = desk.snap.find(&listed.0).map_or(reconnect::DeviceClass::Other, |d| reconnect_class(d.kind));
                    reconnect.register_paired(listed.0, cls, true, now);
                    desk.outcome(listed.0, true, 0);
                }
                Note::PairingFailed { addr, reason } => {
                    log!("[cufflinks.pair] addr={} paired=0 reason={:#04x}", addr, reason);
                    let listed = canon(&h, addr);
                    requests.done(&listed.0);
                    if pending.is_some_and(|p| p.addr == listed.0) { pending = None; desk.settle(); }
                    desk.outcome(listed.0, false, reason);
                }
                Note::Encrypted { handle } => log!("[cufflinks.encrypted] handle={:#06x}", handle),
                Note::Refused { opcode, status } => {
                    log!("[cufflinks.refused] opcode={:#06x} status={:#04x}", opcode, status);
                    // The controller refused the page outright: no ConnectFailed follows.
                    if opcode == hci::op::CREATE_CONNECTION {
                        if let Some((addr, _)) = reconnect_paging.take() { reconnect.on_connect_failed(addr, now); }
                    }
                }
                Note::Failed(e) => { log!("[cufflinks.failed] step=bringup reason={:?}", e); return End::Gone; }
                Note::BondsChanged => { store::save(&h.bonds); sync_bonds(&h, desk); }
                Note::HidReady { handle, addr, le, keyboard, pointer, boot } => {
                    let device = hid.add(handle).unwrap_or(0);
                    ring.set_hid_links(hid.count());
                    log!("[cufflinks.hid] addr={} handle={:#06x} device={} le={} keyboard={} pointer={} boot={}",
                        addr, handle, device, le as u8, keyboard as u8, pointer as u8, boot as u8);
                    let listed = canon(&h, addr);
                    requests.done(&listed.0);
                    desk.set(&listed.0, u::PAIRING, false);
                    desk.set(&listed.0, u::CONNECTED | u::IN_USE, true);
                    let cls = if keyboard { reconnect::DeviceClass::Keyboard } else if pointer { reconnect::DeviceClass::Mouse } else { reconnect::DeviceClass::Other };
                    reconnect.register_paired(listed.0, cls, true, now);
                }
                Note::PadReady { handle, addr, kind } => {
                    let device = hid.add(handle).unwrap_or(0);
                    ring.set_hid_links(hid.count());
                    let product = match kind { sex_gamepad::Kind::DualSense => 0x0CE6, sex_gamepad::Kind::DualShock4 => 0x09CC, _ => 0 };
                    log!("[cufflinks.pad] addr={} handle={:#06x} device={} kind={}", addr, handle, device, kind as u8);
                    if device != 0 { push_input(ring, HidInput::PadConnected { device, kind: kind as u8, vendor: sex_gamepad::identify::SONY, product }); }
                    let listed = canon(&h, addr);
                    requests.done(&listed.0);
                    desk.set(&listed.0, u::PAIRING, false);
                    desk.set(&listed.0, u::CONNECTED | u::IN_USE, true);
                }
                Note::Pad { handle, state, battery } => {
                    let Some(device) = hid.id(handle) else { continue };
                    let battery = battery.map_or(sex_pdx::app_pad::NO_BATTERY, |b| b.percent.min(100) | if b.charging { sex_pdx::app_pad::CHARGING } else { 0 });
                    let t = |v: i16| (v.max(0) >> 7) as u8;
                    // States come fast and each one is whole: a full mailbox drops this one.
                    let _ = ring.hid_push(HidInput::Pad { device, buttons: state.buttons & sex_pdx::app_pad::BUTTONS, battery,
                        sticks: [state.left_x, state.left_y, state.right_x, state.right_y], triggers: [t(state.left_trigger), t(state.right_trigger)] });
                }
                Note::HidFailed { handle, code } => {
                    log!("[cufflinks.hid.failed] handle={:#06x} code={:#04x}", handle, code);
                    if let Some(a) = links.iter().find(|l| l.0 == handle).map(|l| l.1) {
                        desk.set(&a.0, u::PAIRING, false);
                        if requests.done(&a.0) { desk.outcome(a.0, false, code); }
                    }
                }
                Note::AudioSink { handle, sink } => log!("[cufflinks.audio.sink] handle={:#06x} psm={:#06x} avdtp={:#06x} a2dp={:#06x} features={:#06x}",
                    handle, sink.psm, sink.avdtp_version, sink.a2dp_version, sink.features),
                Note::AudioReady { handle, addr, config, frames_per_packet } => {
                    log!("[cufflinks.audio] addr={} handle={:#06x} rate={} mode={:?} blocks={} subbands={} bitpool={} frame_bytes={} frames_per_packet={}",
                        addr, handle, config.rate, config.mode, config.blocks, config.subbands, config.bitpool, config.frame_bytes(), frames_per_packet);
                    sound.ready(handle);
                    let listed = canon(&h, addr);
                    requests.done(&listed.0);
                    desk.set(&listed.0, u::PAIRING, false);
                    desk.set(&listed.0, u::CONNECTED | u::IN_USE, true);
                    reconnect.register_paired(listed.0, reconnect::DeviceClass::AudioHeadphones, true, now);
                }
                Note::AudioStreaming { handle } => { log!("[cufflinks.audio.streaming] handle={:#06x}", handle); sound.streaming(handle); }
                Note::AudioSuspended { handle } => log!("[cufflinks.audio.suspended] handle={:#06x}", handle),
                Note::AudioClosed { handle } => {
                    log!("[cufflinks.audio.closed] handle={:#06x}", handle);
                    sound.gone(handle);
                    if let Some(a) = links.iter().find(|l| l.0 == handle).map(|l| l.1) { desk.set(&a.0, u::IN_USE, false); }
                }
                Note::AudioFailed { handle, code } => {
                    log!("[cufflinks.audio.failed] handle={:#06x} code={:#06x}", handle, code);
                    if let Some(a) = links.iter().find(|l| l.0 == handle).map(|l| l.1) {
                        desk.set(&a.0, u::PAIRING, false);
                        if requests.done(&a.0) { desk.outcome(a.0, false, code as u8); }
                    }
                }
                Note::RemoteReady { handle, addr } => {
                    let followed = buttons.ready(handle);
                    let device = if followed { hid.add(handle | REMOTE_DEVICE) } else { None };
                    ring.set_hid_links(hid.count());
                    log!("[cufflinks.remote] addr={} handle={:#06x} device={} followed={}", addr, handle, device.unwrap_or(0), followed as u8);
                }
                Note::RemoteKey { handle, key, pressed } => {
                    log!("[cufflinks.remote.key] handle={:#06x} key={:?} pressed={}", handle, key, pressed as u8);
                    let d = buttons.key(handle, usage(key), pressed, now);
                    remote_do(ring, &mut h, &hid, handle, d);
                }
                Note::RemoteVolume { handle, volume, changed } => {
                    log!("[cufflinks.remote.volume] handle={:#06x} headset={} changed={}", handle, volume, changed as u8);
                    let d = buttons.volume(handle, volume, changed, sound.master());
                    remote_do(ring, &mut h, &hid, handle, d);
                }
                Note::RemoteNoVolume { handle } => { log!("[cufflinks.remote.volume] handle={:#06x} absolute=0", handle); buttons.no_volume(handle); }
                Note::RemoteClosed { handle } => { log!("[cufflinks.remote.closed] handle={:#06x}", handle); remote_gone(ring, &mut hid, &mut buttons, handle); }
                Note::VoiceReady { handle, addr } => { log!("[cufflinks.voice] addr={} handle={:#06x} slc=1", addr, handle); if mic.ready(handle, now) { h.start_voice(handle); } }
                Note::VoiceOpen { handle, sco, air_mode } => {
                    log!("[cufflinks.voice.open] handle={:#06x} sco={:#06x} air_mode={}", handle, sco, air_mode);
                    mic.open(ring, handle, sco, now);
                }
                Note::VoiceClosed { handle } => { log!("[cufflinks.voice.closed] handle={:#06x}", handle); mic.closed(ring, handle); }
                Note::VoiceFailed { handle, code } => log!("[cufflinks.voice.failed] handle={:#06x} code={:#06x}", handle, code),
                Note::VoiceButton { handle, button } => log!("[cufflinks.voice.button] handle={:#06x} button={:?}", handle, button),
                Note::VoiceGain { handle, mic: is_mic, gain } => log!("[cufflinks.voice.gain] handle={:#06x} mic={} gain={}", handle, is_mic as u8, gain),
                Note::Input { handle, input } => {
                    let Some(device) = hid.id(handle) else { continue };
                    push_input(ring, match input {
                        Input::Keys { modifiers, keys } => HidInput::Keys { device, modifiers, keys: Input::packed_keys(&keys) },
                        Input::Pointer { buttons, dx, dy, wheel } => HidInput::Pointer { device, buttons, dx, dy, wheel },
                    });
                }
            }
        }
        // A comparison nobody answered is refused; a Pair that never connected has failed.
        if let Some(p) = pending.filter(|p| p.expired(now)) {
            log!("[cufflinks.pair] addr={} compare={:06} accepted=0 reason=timeout", Addr(p.addr), p.value);
            h.confirm(p.handle, false);
            pending = None;
            desk.settle();
            desk.outcome(p.addr, false, u::REASON_TIMEOUT);
        }
        while let Some(a) = requests.expired(now) {
            if desk.snap.find(&a).is_some_and(|d| d.has(u::PAIRING)) {
                log!("[cufflinks.ui.pair] addr={} timeout=1", Addr(a));
                desk.outcome(a, false, u::REASON_TIMEOUT);
            }
        }
        desk.pump(now);
        // Priority auto-reconnect for bonded devices (audio & HID first, exponential backoff).
        // Classic only, one page at a time; LE bonds reconnect from their adverts.
        if let Some((addr, since)) = reconnect_paging {
            // Pages time out in about 5 s; a page that never reports (the host
            // skipped it, or a note was lost) must not hold the device forever.
            if now.saturating_sub(since) > RECONNECT_PAGE_MS {
                log!("[cufflinks.reconnect.timeout] addr={}", Addr(addr));
                reconnect_paging = None;
                reconnect.on_connect_failed(addr, now);
            }
        }
        if h.ready() && stopping.is_none() && reconnect_paging.is_none() {
            if let Some(cand) = reconnect.next_due(now) {
                moved = true;
                let found = h.devices().iter().find(|f| f.addr.0 == cand.addr || canon(&h, f.addr).0 == cand.addr).cloned();
                match found {
                    Some(f) if f.transport == Transport::Le => { reconnect.remove(&cand.addr); }
                    Some(f) if Host::is_hid(&f) || Host::is_audio(&f) => {
                        log!("[cufflinks.reconnect] addr={} class={} attempt={}", f.addr, cand.class.as_str(), cand.failed_attempts);
                        reconnect_paging = Some((cand.addr, now));
                        if Host::is_hid(&f) && !(cand.class == reconnect::DeviceClass::AudioHeadphones && Host::is_audio(&f)) {
                            h.connect_hid(&f);
                        } else {
                            h.connect_audio(&f);
                        }
                    }
                    _ => { reconnect.on_connect_failed(cand.addr, now); }
                }
            }
        }
        // A bonded headset that paged us and opened AVDTP without setting a stream up.
        quiet.retain_mut(|q| {
            let (handle, since, open) = *q;
            if !open {
                // Wait for the headset's signaling channel (for at most 30 s), then give
                // it 2 s to set a stream up itself.
                if h.audio_state(handle).is_some() { *q = (handle, now, true); return true; }
                return now.saturating_sub(since) < 30_000;
            }
            if now.saturating_sub(since) < 2_000 { return true; }
            if h.audio_state(handle) == Some(sex_bt::avdtp::State::Idle) {
                log!("[cufflinks.audio.start] handle={:#06x} initiator=1", handle);
                h.start_audio(handle);
            }
            false
        });
        if let Some(handle) = buttons.handle {
            let d = buttons.tick(now, sound.master());
            if d.is_some() { moved = true; }
            remote_do(ring, &mut h, &hid, handle, d);
        }
        // Bell leaves the master volume out only while the headset streaming is the
        // one applying it.
        let applies = buttons.absolute && buttons.handle.is_some() && buttons.handle == sound.handle();
        if applies != headset_volume { headset_volume = applies; sound.headset_volume(applies); }
        if sound.pump(&mut h, now) { moved = true; }
        if mic.pump(ring, &mut h, now) { moved = true; }
        // Controller rumble and lights, from the focused program through Shell and SexUSB.
        while let Some(o) = ring.pad_out_pop() {
            moved = true;
            let Some(handle) = o.device.checked_sub(1).and_then(|d| hid.slots.get(d as usize).copied().flatten()) else { continue };
            let out = sex_gamepad::Out { low: (o.low as u16) << 8 | o.low as u16, high: (o.high as u16) << 8 | o.high as u16, rgb: Some(o.rgb), player: o.player };
            h.pad_output(handle, out, false);
        }
        if !moved { serve(); let _ = sex_pdx::sys_wait_self_ticks(1); }
    }
    if let Some(handle) = sound.handle() { sound.gone(handle); }
    ring.set_sco_wanted(0);
    sound.headset_volume(false);
    for device in 1..=8 { if hid.slots[device as usize - 1].is_some() { push_input(ring, HidInput::Gone { device }); } }
    ring.set_hid_links(0);
    if end == End::Gone { log!("[cufflinks.gone] generation={}", generation); }
    end
}
