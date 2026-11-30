// Host doubles for the PCI config and delay primitives used by power_on.
use std::cell::RefCell;
type Bdf = usize;
const GPU: Bdf = 0;
const AUDIO: Bdf = 1;
const BAR: u32 = 0xa0000000;

#[derive(Default)]
struct Config {
    present: [bool; 2],
    power: [u32; 2],
    bar: [u32; 2],
    ignore_gpu_bar: bool,
}
thread_local! { static CONFIG: RefCell<Config> = RefCell::new(Config::default()); }
fn exists(f: Bdf) -> bool { CONFIG.with_borrow(|c| c.present[f]) }
fn pm_state(f: Bdf) -> Option<u32> { exists(f).then(|| CONFIG.with_borrow(|c| c.power[f])) }
fn set_pm_state(f: Bdf, state: u32) {
    if exists(f) { CONFIG.with_borrow_mut(|c| c.power[f] = state); }
}
fn rd(f: Bdf, offset: u8) -> u32 {
    assert_eq!(offset, 0x10);
    CONFIG.with_borrow(|c| c.bar[f])
}
fn restore(f: Bdf, header: &[u32; 16]) {
    CONFIG.with_borrow_mut(|c| {
        if c.present[f] && !(f == GPU && c.ignore_gpu_bar) { c.bar[f] = header[4]; }
    });
}
fn stall_us(_: usize) {}
macro_rules! serial_println { ($($t:tt)*) => {{ let _ = format_args!($($t)*); }} }

struct Off {
    gpu: Bdf, port: Bdf, port_saved: Option<[u32; 16]>, port_d3: bool,
    saved: Vec<(Bdf, [u32; 16])>, cold: bool, on: bool,
}
include!(env!("DGPU_POWER_SOURCE"));

fn parked() -> Off {
    CONFIG.with_borrow_mut(|c| *c = Config { present: [true; 2], power: [3; 2], ..Config::default() });
    let mut header = [0; 16];
    header[4] = BAR;
    Off { gpu: GPU, port: 2, port_saved: None, port_d3: false,
          saved: vec![(GPU, header), (AUDIO, [0; 16])], cold: true, on: false }
}

#[test]
fn missing_audio_function_invalidates_the_wake() {
    let mut o = parked();
    CONFIG.with_borrow_mut(|c| c.present[AUDIO] = false);
    assert!(!power_on(&mut o));
    assert!(!o.on);
    assert_eq!(pm_state(GPU), Some(3));
    CONFIG.with_borrow_mut(|c| c.present[AUDIO] = true);
    assert!(power_on(&mut o));
    assert_eq!(pm_state(AUDIO), Some(0));
}

#[test]
fn rejected_bar_write_preserves_snapshot_for_retry() {
    let mut o = parked();
    CONFIG.with_borrow_mut(|c| c.ignore_gpu_bar = true);
    assert!(!power_on(&mut o));
    assert!(!o.on);
    assert_eq!(pm_state(GPU), Some(3));
    assert_eq!(pm_state(AUDIO), Some(3));
    CONFIG.with_borrow_mut(|c| c.ignore_gpu_bar = false);
    assert!(power_on(&mut o));
    assert_eq!(rd(GPU, 0x10), BAR);
}
