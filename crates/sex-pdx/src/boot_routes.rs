// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! BOOT's fixed service routes as a table: which service holds which slot to which
//! other service, and the boot-log lines that record each grant. The kernel walks the
//! table once, before the capability graph is sealed; nothing here is used at run time.
//! Routes that need more than a table row (typed grants, catalog rows) stay in the
//! kernel's `init`.
use core::fmt::{self, Write};

/// A BOOT service, by its fixed domain id.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Svc {
    Display = 1, Drive = 2, Shell = 3, Input = 4, Usb = 5, Bar = 6, Linen = 7, Store = 8,
    Quil = 9, Bell = 10, Files = 11, Spindle = 12, Net = 13, Sext = 14, Browser = 15,
}
/// Ids of the services that were spawned, indexed by `Svc`; 0 is "absent".
pub type Ids = [u32; 16];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Domain(Svc),
    /// The kernel's input ring, not a service.
    InputRing,
}

/// The grant line says `optional=1`.
pub const OPT: u8 = 1;
/// The older spelling of the grant line (`[bootgraph.cap.grant] from=...`) follows.
pub const ALT: u8 = 2;
/// No `[bootgraph.cap.grant from=...]` line; `before`/`after` or `ALT` record the grant.
pub const QUIET: u8 = 4;
/// The slot must be empty: BOOT stops rather than replace a capability.
pub const FRESH: u8 = 8;

/// Slot 9 of sexusb: decoded mouse reports go straight to sexinput.
pub const SLOT_USB_INPUT: u64 = 9;

pub struct Route {
    pub to: Svc,
    pub slot: u64,
    /// The slot as the grant line names it.
    pub name: &'static str,
    pub target: Target,
    /// Services that must also be present for this route to be made.
    pub needs: &'static [Svc],
    pub flags: u8,
    /// Lines before and after the grant line. `{to}`, `{target}`, `{slot}` and `{slotx}`
    /// (hex) are filled in.
    pub before: &'static str,
    pub after: &'static str,
    /// Appended inside the grant line, after `optional=1`.
    pub tail: &'static str,
}

const fn route(to: Svc, slot: u64, name: &'static str, target: Svc, flags: u8) -> Route {
    Route { to, slot, name, target: Target::Domain(target), needs: &[], flags, before: "", after: "", tail: "" }
}
impl Route {
    const fn needs(mut self, needs: &'static [Svc]) -> Self { self.needs = needs; self }
    const fn before(mut self, line: &'static str) -> Self { self.before = line; self }
    const fn after(mut self, line: &'static str) -> Self { self.after = line; self }
    const fn tail(mut self, tail: &'static str) -> Self { self.tail = tail; self }
    const fn ring(mut self) -> Self { self.target = Target::InputRing; self }
}

use Svc::*;
use crate::{SLOT_BELL, SLOT_BLOCK, SLOT_DISPLAY, SLOT_INPUT, SLOT_LINEN, SLOT_NET, SLOT_QUIL, SLOT_SEXSTORE,
    SLOT_SHELL, SLOT_SILKBAR, SLOT_SPINDLE, SLOT_STORAGE};
// Lines below spell these two slots out.
const _: () = assert!(SLOT_BELL == 12 && SLOT_NET == 18);

/// Made before devices are found and leased.
pub static EARLY: [Route; 12] = [
    // Return edges for authenticated display-ready messages.
    route(Display, SLOT_SHELL, "SLOT_SHELL", Shell, 0),
    route(Display, SLOT_SILKBAR, "SLOT_SILKBAR", Bar, 0),
    // Shell-ready return edge. Private shell slot 9 is free; slot 3 keeps the initial
    // self-signal capability in this domain.
    route(Shell, crate::shell_ready::SLOT_SHELL_INPUT_READY, "SLOT_SHELL_INPUT_READY", Input, FRESH),
    route(Shell, SLOT_DISPLAY, "SLOT_DISPLAY", Display, ALT),
    route(Shell, SLOT_SHELL, "SLOT_SHELL", Shell, ALT).needs(&[Display]),
    // Shell sends workspace messages to SilkBar.
    route(Shell, SLOT_SILKBAR, "SLOT_SILKBAR", Bar, OPT | ALT).needs(&[Display]),
    route(Shell, SLOT_SEXSTORE, "SLOT_SEXSTORE", Store, OPT | ALT).needs(&[Display])
        .before("[kernel.sexstore.cap] shell={to} store={target}"),
    // Shell may list Bell's notifications.
    route(Shell, SLOT_BELL, "SLOT_BELL", Bell, OPT | ALT).needs(&[Display])
        .before("[kernel.sexbell.cap.shell] shell→bell slot=12"),
    // The panel tray reads Wi-Fi state (`wifi_status` admits the Shell).
    route(Shell, SLOT_NET, "SLOT_NET", Net, OPT | ALT | QUIET).needs(&[Display])
        .after("✓ Phase 25: Capabilities granted to silk-shell"),
    route(Input, SLOT_INPUT, "SLOT_INPUT", Input, ALT).ring().needs(&[Display, Shell]),
    // Input forwards events to the Shell.
    route(Input, SLOT_SHELL, "SLOT_SHELL", Shell, ALT).needs(&[Display])
        .after("✓ Phase 25: Capabilities granted to sexinput"),
    route(Usb, SLOT_USB_INPUT, "9", Input, OPT | ALT).needs(&[Display, Shell])
        .before("✓ cap.route: sexusb->sexinput slot 9"),
];

/// Made after devices are found and leased.
pub static LATE: [Route; 21] = [
    // SilkBar reaches Display on its own, so its updates do not depend on the Shell.
    route(Bar, SLOT_DISPLAY, "SLOT_DISPLAY", Display, 0).before("✓ SilkBar v8: Capability SLOT_DISPLAY granted"),
    // SilkBar may only list Bell's notifications; Bell's own allowlist is the second check.
    route(Bar, SLOT_BELL, "SLOT_BELL", Bell, OPT).needs(&[Display])
        .before("[kernel.sexbell.cap.silkbar] silkbar→bell slot=12"),
    route(Linen, SLOT_DISPLAY, "SLOT_DISPLAY", Display, 0)
        .before("✓ Phase 25: Capability SLOT_DISPLAY granted to linen"),
    route(Linen, SLOT_STORAGE, "SLOT_STORAGE", Files, OPT).needs(&[Display])
        .before("[kernel.cap.storage.linen] slot={slot} target_pd={target}"),
    route(Shell, SLOT_LINEN, "SLOT_LINEN", Linen, OPT).needs(&[Display])
        .before("[kernel.cap.linen.route] shell->linen slot={slot}"),
    route(Shell, SLOT_QUIL, "SLOT_QUIL", Quil, OPT).before("[kernel.cap.quil.route] shell->quil slot={slot}"),
    route(Quil, SLOT_DISPLAY, "SLOT_DISPLAY", Display, 0).needs(&[Shell])
        .before("✓ Capability SLOT_DISPLAY granted to quil"),
    route(Quil, SLOT_STORAGE, "SLOT_STORAGE", Files, OPT).needs(&[Shell, Display])
        .before("[kernel.cap.storage.quil] quil->sexfiles slot={slot}"),
    // Quil's document controls use the same fixed edge its BOOT-reserved successor has.
    route(Quil, SLOT_SHELL, "SLOT_SHELL", Shell, QUIET | FRESH)
        .before("[boot.app.route] target={to} slot={slot} service={target} runtime_mint=0"),
    // Shell sends key events to Spindle.
    route(Shell, SLOT_SPINDLE, "SLOT_SPINDLE", Spindle, OPT)
        .before("[kernel.cap.spindle.route] shell->spindle slot={slot}"),
    // Bell listens on its own slot and hands accepted notifications to the Shell.
    route(Bell, SLOT_SHELL, "SLOT_SHELL", Shell, OPT).before("[kernel.sexbell.cap] self slot=12")
        .tail(" reason=notifications"),
    route(Bell, SLOT_BELL, "SLOT_BELL", Bell, OPT),
    // Spindle's console bridges.
    route(Spindle, SLOT_DISPLAY, "SLOT_DISPLAY", Display, 0)
        .before("[kernel.cap.display.spindle] spindle->sexdisplay slot={slot}"),
    route(Spindle, SLOT_STORAGE, "SLOT_STORAGE", Files, OPT)
        .before("[kernel.cap.storage.spindle] spindle->sexfiles slot={slot}"),
    route(Spindle, SLOT_BELL, "SLOT_BELL", Bell, OPT).before("[kernel.cap.bell.spindle] spindle->sexbell slot={slot}"),
    route(Spindle, SLOT_LINEN, "SLOT_LINEN", Linen, OPT)
        .before("[kernel.cap.linen.spindle] spindle->linen slot={slot}"),
    route(Spindle, SLOT_SHELL, "SLOT_SHELL", Shell, OPT)
        .before("[kernel.cap.shell.spindle] spindle->silkshell slot={slot}")
        .after("[kernel.cap.spindle] storage=true bell=true linen=true shell=true"),
    // Files asks SexUSB for USB disks' sectors; SexUSB tells Files when a disk comes or
    // goes. Both are enqueues; neither side waits on the other's loop.
    route(Files, crate::usb_disk::SLOT, "", Usb, QUIET),
    route(Usb, crate::usb_disk::SLOT, "", Files, QUIET)
        .after("[kernel.cap.usb_disk] files={target} usb={to} slot={slotx}"),
    // Files sends block and DMA calls to the drive service.
    route(Files, SLOT_BLOCK, "SLOT_BLOCK", Drive, OPT).before("[kernel.cap.block] sexfiles->sexdrive slot={slot}"),
    route(Browser, SLOT_NET, "", Net, QUIET)
        .before("[slot.net.grant.browser.begin] target=kaleidoscope slot=18 pd={to}")
        .after("[slot.net.grant.browser.ok] slot=18 kaleido_pd={to}"),
];

/// One boot-log line, built whole so it reaches the log in one piece.
pub struct Line { bytes: [u8; 160], len: usize }
impl Line {
    fn new() -> Self { Self { bytes: [0; 160], len: 0 } }
    pub fn as_str(&self) -> &str { core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("") }
}
impl Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len.checked_add(s.len()).filter(|end| *end <= self.bytes.len()).ok_or(fmt::Error)?;
        self.bytes[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

struct Shown(Target, u32);
impl fmt::Display for Shown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 { Target::InputRing => f.write_str("input_ring"), Target::Domain(_) => write!(f, "{}", self.1) }
    }
}

impl Route {
    /// The ids this route joins, or `None` when a service it needs is absent.
    pub fn ends(&self, ids: &Ids) -> Option<(u32, u32)> {
        let to = ids[self.to as usize];
        let target = match self.target { Target::Domain(service) => ids[service as usize], Target::InputRing => to };
        (to != 0 && target != 0 && self.needs.iter().all(|service| ids[*service as usize] != 0)).then_some((to, target))
    }

    fn template(&self, text: &str, to: u32, target: u32, emit: &mut dyn FnMut(&str)) {
        if text.is_empty() { return; }
        let mut line = Line::new();
        let mut rest = text;
        while let Some(open) = rest.find('{') {
            let close = open + rest[open..].find('}').expect("BOOT_ROUTE_TEMPLATE");
            let _ = line.write_str(&rest[..open]);
            let _ = match &rest[open + 1..close] {
                "to" => write!(line, "{}", to),
                "target" => write!(line, "{}", target),
                "slot" => write!(line, "{}", self.slot),
                "slotx" => write!(line, "{:#x}", self.slot),
                _ => panic!("BOOT_ROUTE_TEMPLATE"),
            };
            rest = &rest[close + 1..];
        }
        let _ = line.write_str(rest);
        emit(line.as_str());
    }

    /// The boot-log lines of a grant that was made, in order.
    pub fn granted(&self, to: u32, target: u32, emit: &mut dyn FnMut(&str)) {
        let optional = if self.flags & OPT != 0 { " optional=1" } else { "" };
        let shown = Shown(self.target, target);
        self.template(self.before, to, target, emit);
        if self.flags & QUIET == 0 {
            let mut line = Line::new();
            let _ = write!(line, "[bootgraph.cap.grant from=kernel to={} slot={} target={} ok=1{}{}]", to, self.name, shown, optional, self.tail);
            emit(line.as_str());
        }
        if self.flags & ALT != 0 {
            let mut line = Line::new();
            let _ = write!(line, "[bootgraph.cap.grant] from=kernel to={} slot={} target={} ok=1{}", to, self.name, shown, optional);
            emit(line.as_str());
        }
        self.template(self.after, to, target, emit);
    }

    /// The boot-log line of a route left out because a service is absent.
    pub fn absent(&self, ids: &Ids, emit: &mut dyn FnMut(&str)) {
        if self.name.is_empty() { return; }
        let target = match self.target { Target::Domain(service) => ids[service as usize], Target::InputRing => 0 };
        let mut line = Line::new();
        let _ = write!(line, "[bootgraph.cap.grant from=kernel to={} slot={} target={} ok=0 optional=1 reason=absent]", ids[self.to as usize], self.name, Shown(self.target, target));
        emit(line.as_str());
    }
}
