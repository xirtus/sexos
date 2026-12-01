// Test actual sexacpi wake dispatch with a resource that reports stale/on, off, or unknown.
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
type AmlName = &'static str;
struct Aml { state: Option<bool> }
static DENIED: AtomicU64 = AtomicU64::new(0);
thread_local! { static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) }; }
macro_rules! serial_println {
    ($($t:tt)*) => { LOG.with_borrow_mut(|log| log.push(format!($($t)*))) };
}
fn resources(_: &Aml, dev: &AmlName) -> Vec<AmlName> {
    if *dev == "PEG1" { vec!["PG00"] } else { vec![] }
}
trait PathString { fn as_string(&self) -> String; }
impl PathString for AmlName { fn as_string(&self) -> String { self.to_string() } }
fn park_branch_inputs(_: &Aml) { panic!("test names are not the x17 resource") }
fn needed_elsewhere(_: &Aml, _: &[AmlName], _: &[AmlName], _: &AmlName) -> bool { false }
thread_local! { static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
fn resource_on(aml: &Aml, _: &AmlName) -> Option<bool> {
    READS.set(READS.get() + 1);
    aml.state
}
fn eval_result(_: &Aml, node: &AmlName, method: &str, _: Vec<()>) -> Result<Option<()>, &'static str> {
    match (*node, method) {
        ("PEG1", "_PS3") => Ok(Some(())),
        ("PG00", "_OFF") | ("PG00", "_ON") => Err("mock firmware error"),
        ("PEG1", "_PS0") => Ok(None),
        ("PEGP", "_PS0") => Ok(Some(())),
        _ => panic!("unexpected AML method"),
    }
}
fn power_error(_: &Aml, error: &str, phase: &str) { serial_println!("[gpu.{}] aml_error={:?}", phase, error); }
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

#[test]
fn failed_off_keeps_observed_status_and_reports_method_error() {
    let mut steps = String::new();
    let count = acpi_off(&Aml { state: Some(true) }, &[], &[], &"PEG1", &mut steps);
    assert_eq!(count, 0);
    assert_eq!(READS.get(), 2);
    assert_eq!(steps, " PEG1._PS3 PG00._OFF sta=1");
    LOG.with_borrow(|log| assert_eq!(log, &[
        "[gpu.park] PEG1._PS3 result=ok refused=0",
        "[gpu.park] resource=PG00 sta_before=1 call_off=1",
        "[gpu.park] PG00._OFF result=error refused=0",
        "[gpu.park] aml_error=\"mock firmware error\"",
        "[gpu.park] resource=PG00 sta_after=1"]));
}

#[test]
fn already_off_skips_the_rail_call_and_post_read() {
    let mut steps = String::new();
    assert_eq!(acpi_off(&Aml { state: Some(false) }, &[], &[], &"PEG1", &mut steps), 1);
    assert_eq!(READS.get(), 1);
    LOG.with_borrow(|log| assert_eq!(log, &[
        "[gpu.park] PEG1._PS3 result=ok refused=0",
        "[gpu.park] resource=PG00 sta_before=0 call_off=0"]));
}
