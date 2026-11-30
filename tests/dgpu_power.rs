// Host doubles for the PCI config and delay primitives used by power_on.
use std::cell::RefCell;
#[derive(Clone, Copy, PartialEq, Eq)]
struct Bdf { bus: u8, dev: u8, func: usize }
impl std::fmt::Display for Bdf {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { write!(f, "{}", self.func) }
}
const GPU: Bdf = Bdf { bus: 1, dev: 0, func: 0 };
const AUDIO: Bdf = Bdf { func: 1, ..GPU };
fn slot(f: Bdf) -> usize { if f.bus == 0 { 2 } else { f.func } }
const BAR: u32 = 0xa0000000;

#[derive(Default)]
struct Config {
    present: [bool; 3],
    power: [u32; 3],
    headers: [[u32; 16]; 3],
    ignored: Option<(Bdf, usize)>,
}
thread_local! { static CONFIG: RefCell<Config> = RefCell::new(Config::default()); }
fn exists(f: Bdf) -> bool { CONFIG.with_borrow(|c| c.present[slot(f)]) }
fn pm_state(f: Bdf) -> Option<u32> { exists(f).then(|| CONFIG.with_borrow(|c| c.power[slot(f)])) }
fn set_pm_state(f: Bdf, state: u32) {
    if exists(f) { CONFIG.with_borrow_mut(|c| c.power[slot(f)] = state); }
}
fn rd(f: Bdf, offset: u8) -> u32 {
    CONFIG.with_borrow(|c| c.headers[slot(f)][offset as usize / 4])
}
fn functions(_: u8, _: u8) -> Vec<Bdf> { [GPU, AUDIO].into_iter().filter(|f| exists(*f)).collect() }
fn save(f: Bdf) -> [u32; 16] { CONFIG.with_borrow(|c| c.headers[slot(f)]) }
fn restore(f: Bdf, header: &[u32; 16]) {
    CONFIG.with_borrow_mut(|c| {
        if c.present[slot(f)] {
            for (i, value) in header.iter().enumerate() {
                if c.ignored != Some((f, i)) { c.headers[slot(f)][i] = *value; }
            }
        }
    });
}
fn wake_port_trace(_: &Off, _: &str) {}
fn stall_us(_: usize) {}
macro_rules! serial_println { ($($t:tt)*) => {{ let _ = format_args!($($t)*); }} }

struct Off {
    gpu: Bdf, port: Bdf, port_saved: Option<[u32; 16]>, port_alone: bool, port_d3: bool,
    saved: Vec<(Bdf, [u32; 16])>, cold: bool, on: bool,
}
include!(env!("DGPU_POWER_SOURCE"));

fn parked() -> Off {
    CONFIG.with_borrow_mut(|c| *c = Config { present: [true; 3], power: [3; 3], ..Config::default() });
    let mut header = [0; 16];
    header[4] = BAR;
    Off { gpu: GPU, port: Bdf { bus: 0, dev: 1, func: 0 }, port_saved: None, port_alone: false, port_d3: false,
          saved: vec![(GPU, header), (AUDIO, [0; 16])], cold: true, on: false }
}

#[test]
fn missing_audio_function_invalidates_the_wake() {
    let mut o = parked();
    CONFIG.with_borrow_mut(|c| c.present[AUDIO.func] = false);
    assert!(!power_on(&mut o));
    assert!(!o.on);
    assert_eq!(pm_state(GPU), Some(3));
    CONFIG.with_borrow_mut(|c| c.present[AUDIO.func] = true);
    assert!(power_on(&mut o));
    assert_eq!(pm_state(AUDIO), Some(0));
}

#[test]
fn rejected_bar_write_preserves_snapshot_for_retry() {
    let mut o = parked();
    CONFIG.with_borrow_mut(|c| c.ignored = Some((GPU, 4)));
    assert!(!power_on(&mut o));
    assert!(!o.on);
    assert_eq!(pm_state(GPU), Some(3));
    assert_eq!(pm_state(AUDIO), Some(3));
    CONFIG.with_borrow_mut(|c| c.ignored = None);
    assert!(power_on(&mut o));
    assert_eq!(rd(GPU, 0x10), BAR);
}

#[test]
fn hda_bar_upper_word_is_verified_and_survives_rollback() {
    let mut o = parked();
    o.saved[1].1[4] = 0x8000_0004; // 64-bit memory BAR.
    o.saved[1].1[5] = 3; // Both low bits here are address bits.
    CONFIG.with_borrow_mut(|c| c.ignored = Some((AUDIO, 5)));
    assert!(!power_on(&mut o));
    assert!(!o.on);
    assert_eq!(pm_state(AUDIO), Some(3));
    CONFIG.with_borrow_mut(|c| c.ignored = None);
    assert!(power_on(&mut o));
    assert_eq!(rd(AUDIO, 0x14), 3);
}

#[test]
fn missing_sibling_cannot_replace_next_park_snapshot() {
    let mut o = parked();
    assert!(power_on(&mut o));
    CONFIG.with_borrow_mut(|c| c.present[AUDIO.func] = false);
    assert!(!prepare(&mut o));
    assert!(o.on);
    assert_eq!(o.saved.len(), 2);
    assert_eq!(pm_state(GPU), Some(0));
    CONFIG.with_borrow_mut(|c| c.present[AUDIO.func] = true);
    assert!(prepare(&mut o));
    assert!(power_on(&mut o));
}

#[test]
fn io_and_legacy_memory_reserved_bits_do_not_hide_address_errors() {
    let mut o = parked();
    o.saved[0].1[6] = 0x3f9; // I/O BAR with bit 1 reserved.
    o.saved[0].1[7] = 0x0008_0002; // Legacy below-1MiB memory BAR.
    CONFIG.with_borrow_mut(|c| {
        c.headers[GPU.func] = o.saved[0].1;
        c.headers[GPU.func][6] |= 2;
        c.headers[GPU.func][7] |= 0xfff0_0000;
    });
    assert!(bars_restored(GPU, &o.saved[0].1));
    CONFIG.with_borrow_mut(|c| c.headers[GPU.func][6] ^= 4);
    assert!(!bars_restored(GPU, &o.saved[0].1));
}

#[test]
fn bridge_routing_failure_blocks_the_child_and_can_retry() {
    let mut o = parked();
    let mut bridge = [0u32; 16];
    bridge[6] = 0x0001_0100; // primary 0, secondary 1, subordinate 1
    o.port_saved = Some(bridge);
    o.port_d3 = true;
    CONFIG.with_borrow_mut(|c| c.ignored = Some((o.port, 6)));
    assert!(!restore_port(&mut o));
    assert!(o.port_d3);
    assert_eq!(pm_state(GPU), Some(3));
    assert!(!power_on(&mut o)); // Combined restore also fails closed.
    CONFIG.with_borrow_mut(|c| c.ignored = None);
    assert!(restore_port(&mut o));
    assert!(!o.port_d3);
    assert_eq!(pm_state(o.port), Some(0));
    assert_eq!(rd(o.port, 0x18), bridge[6]);
    assert_eq!(pm_state(GPU), Some(3));
    assert!(power_on(&mut o));
}
