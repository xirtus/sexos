// Test actual sexacpi wake dispatch with a resource that reports stale/on, off, or unknown.
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};
type AmlName = &'static str;
struct Aml { state: Option<bool> }
struct Gpu { index: usize, port_alone: bool, port_d0_supported: bool }
struct Parked { g: Gpu, port_node: Option<AmlName>, gpu_node: Option<AmlName> }
mod w {
    pub const OK: u64 = 0;
    pub const UNAVAILABLE: u64 = 5;
    pub const DGPU_RESTORE: u64 = 3;
    pub const DGPU_PORT_D0: u64 = 5;
}
thread_local! {
    static PORT_READY: Cell<bool> = const { Cell::new(false) };
    static REJECT_PORT: Cell<bool> = const { Cell::new(false) };
    static CHILD_REACHED: Cell<bool> = const { Cell::new(false) };
}
fn bounded<R>(f: impl FnOnce() -> R) -> R { f() }
fn dgpu(op: u64, _: usize, _: u64, _: u64) -> [u64; 5] {
    match op {
        w::DGPU_PORT_D0 if REJECT_PORT.get() => [w::UNAVAILABLE, 0, 0, 0, 0],
        w::DGPU_PORT_D0 => { PORT_READY.set(true); [w::OK, 0, 0, 0, 0] }
        w::DGPU_RESTORE => {
            PORT_READY.set(true); // An older combined restore enables the bridge here.
            let on = u64::from(CHILD_REACHED.get());
            [w::OK, on, on, 0, 0]
        }
        _ => panic!("unexpected firmware op"),
    }
}
static DENIED: AtomicU64 = AtomicU64::new(0);
thread_local! { static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) }; }
macro_rules! serial_println {
    ($($t:tt)*) => { LOG.with_borrow_mut(|log| log.push(format!($($t)*))) };
}
fn resources(_: &Aml, dev: &AmlName) -> Vec<AmlName> {
    if *dev == "PEG1" { vec!["PG00"] } else { vec![] }
}
fn resource_on(aml: &Aml, _: &AmlName) -> Option<bool> { aml.state }
fn eval_result(_: &Aml, node: &AmlName, method: &str, _: Vec<()>) -> Result<Option<()>, &'static str> {
    match (*node, method) {
        ("PG00", "_ON") => Err("mock firmware error"),
        ("PEG1", "_PS0") => Ok(None),
        ("PEGP", "_PS0") => { CHILD_REACHED.set(PORT_READY.get()); Ok(Some(())) },
        _ => panic!("unexpected AML method"),
    }
}
include!(env!("DGPU_WAKE_AML_SOURCE"));

#[test]
fn on_status_skips_rail_method_and_reports_both_device_methods() {
    let aml = Aml { state: Some(true) };
    acpi_on(&aml, &"PEG1");
    acpi_on(&aml, &"PEGP");
    LOG.with_borrow(|log| assert_eq!(log, &[
        "[gpu.wake] resource=PG00 sta=1 call_on=0",
        "[gpu.wake] PEG1._PS0 result=absent refused=0",
        "[gpu.wake] PEGP._PS0 result=ok refused=0"]));
}

#[test]
fn off_and_unknown_status_report_the_attempt_and_firmware_error() {
    for (state, label) in [(Some(false), "0"), (None, "unknown")] {
        LOG.with_borrow_mut(Vec::clear);
        acpi_on(&Aml { state }, &"PEG1");
        LOG.with_borrow(|log| {
            assert_eq!(log[0], format!("[gpu.wake] resource=PG00 sta={label} call_on=1"));
            assert_eq!(log[1], "[gpu.wake] PG00._ON result=error refused=0");
            assert!(log[2].contains("mock firmware error"));
            assert_eq!(log[3], "[gpu.wake] PEG1._PS0 result=absent refused=0");
        });
    }
}

fn parked() -> Parked {
    Parked { g: Gpu { index: 0, port_alone: true, port_d0_supported: true },
             port_node: Some("PEG1"), gpu_node: Some("PEGP") }
}

#[test]
fn endpoint_method_can_access_its_parent_before_endpoint_restore() {
    let p = parked();
    assert_eq!(restore_gpu(&Aml { state: Some(true) }, &p), [w::OK, 1, 1, 0, 0]);
}

#[test]
fn rejected_parent_prevents_child_method_and_endpoint_restore() {
    REJECT_PORT.set(true);
    let p = parked();
    assert_eq!(restore_gpu(&Aml { state: Some(true) }, &p)[0], w::UNAVAILABLE);
    assert!(!PORT_READY.get());
    LOG.with_borrow(|log| assert!(!log.iter().any(|s| s.contains("PEGP._PS0"))));
}

#[test]
fn unadvertised_or_shared_port_uses_existing_combined_path() {
    for (dedicated, supported) in [(false, true), (true, false)] {
        PORT_READY.set(false);
        let mut p = parked();
        p.g.port_alone = dedicated;
        p.g.port_d0_supported = supported;
        if !dedicated { p.port_node = None; }
        let r = restore_gpu(&Aml { state: Some(true) }, &p);
        assert_eq!(r, [w::OK, 0, 0, 0, 0]);
        assert!(PORT_READY.get());
    }
}
