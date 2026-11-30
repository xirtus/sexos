//! Run with scripts/display_tray_redraw_host_gate.sh.
extern crate self as sex_pdx;

#[path = "../crates/sex-pdx/src/tray.rs"]
mod tray;
#[path = "../crates/sex-pdx/src/window_motion.rs"]
mod window_motion;

use tray::{Menu, Status, View};

static mut TRAY_STATUS: Status = Status::UNKNOWN;
static mut TRAY_LABEL: u64 = 0;
static mut TRAY_VIEW: View = View {
    menu: Menu::None,
    month_offset: 0,
};
static mut MOTION: window_motion::Motion<32> = window_motion::Motion::new();
static mut SILKBAR_ANIM: PressRecorder = PressRecorder(Vec::new());

// The animation boundary records each requested press so a refresh cannot
// silently restart the highlight on an already open menu.
enum ModuleSlot {
    Chip1,
    Clock,
}
struct PressRecorder(Vec<usize>);
impl PressRecorder {
    fn trigger_press(&mut self, slot: usize, _: u64, on: bool) {
        assert!(on);
        self.0.push(slot);
    }
}
fn get_ticks() -> u64 {
    100
}
#[macro_export]
macro_rules! serial_record { ($($arg:tt)*) => {{ let _ = format_args!($($arg)*); }} }

struct Message {
    type_id: u64,
    caller_pd: u32,
    arg0: u64,
    arg1: u64,
    arg2: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Redraw {
    strip: bool,
    full: bool,
}

fn receive(caller_pd: u32, status: Status, label: u64, view_word: u64) -> Redraw {
    let msg = Message {
        type_id: tray::OP_TRAY,
        caller_pd,
        arg0: status.wire(),
        arg1: label,
        arg2: view_word,
    };
    let mut needs_top_strip_redraw = false;
    let mut needs_full_redraw = false;
    include!(env!("DISPLAY_TRAY_ARM"));
    Redraw {
        strip: needs_top_strip_redraw,
        full: needs_full_redraw,
    }
}

#[test]
fn shell_reports_repaint_only_the_tray_regions_that_changed() {
    let shell = 3;
    let closed = View::default().wire();
    let quick = View {
        menu: Menu::Quick,
        month_offset: 0,
    }
    .wire();
    let calendar = View {
        menu: Menu::Calendar,
        month_offset: 0,
    }
    .wire();
    let next_month = View {
        menu: Menu::Calendar,
        month_offset: 1,
    }
    .wire();
    let label = tray::label_wire(b"US");
    let de = tray::label_wire(b"DE");
    let quiet = Status {
        sound: true,
        volume: 25,
        ..Status::UNKNOWN
    };
    let loud = Status {
        volume: 75,
        ..quiet
    };
    let none = Redraw::default();
    let strip = Redraw {
        strip: true,
        full: false,
    };

    assert_eq!(receive(shell, Status::UNKNOWN, 0, closed), none);
    assert_eq!(receive(shell, quiet, 0, closed), strip);
    assert_eq!(receive(shell, quiet, label, closed), strip);
    for _ in 0..8 {
        assert_eq!(receive(shell, quiet, label, closed), none);
    }

    assert_eq!(receive(4, loud, de, quick), none);
    assert_eq!(receive(shell, loud, de, 0xff), none);
    assert_eq!(receive(shell, quiet, label, closed), none);

    assert!(receive(shell, quiet, label, quick).full);
    assert_eq!(receive(shell, quiet, label, quick), none);
    assert!(receive(shell, loud, label, quick).full);
    assert!(receive(shell, loud, de, quick).full);
    assert!(receive(shell, loud, de, calendar).full);
    assert!(receive(shell, loud, de, next_month).full);
    assert_eq!(receive(shell, loud, de, next_month), none);
    assert!(receive(shell, loud, de, closed).full);
    assert_eq!(receive(shell, loud, de, closed), none);
    assert_eq!(receive(shell, quiet, de, closed), strip);
    let presses = unsafe { &(*core::ptr::addr_of!(SILKBAR_ANIM)).0 };
    assert_eq!(
        presses,
        &[ModuleSlot::Chip1 as usize, ModuleSlot::Clock as usize]
    );
}
