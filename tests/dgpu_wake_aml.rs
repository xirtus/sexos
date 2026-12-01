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
fn resource_on(aml: &Aml, _: &AmlName) -> Option<bool> { aml.state }
fn eval_result(_: &Aml, node: &AmlName, method: &str, _: Vec<()>) -> Result<Option<()>, &'static str> {
    match (*node, method) {
        ("PG00", "_ON") => Err("mock firmware error"),
        ("PEG1", "_PS0") => Ok(None),
        ("PEGP", "_PS0") => Ok(Some(())),
        _ => panic!("unexpected AML method"),
    }
}
fn wake_error(_: &Aml, error: &str) { serial_println!("[gpu.wake] aml_error={:?}", error); }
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
