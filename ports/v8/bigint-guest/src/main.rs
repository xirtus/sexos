// SPDX-License-Identifier: GPL-3.0-only
#![no_std]
#![no_main]

extern "C" {
    fn probe_bigint() -> i32;
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let status = unsafe { probe_bigint() };
    let me = sex_pdx::app_lifecycle::catalog(sex_pdx::app_lifecycle::SELF_CATALOG_SLOT)
        .expect("guest identity");
    sex_pdx::serial_record!(
        "[v8.bigint] target={} task={} status={}", me.target_pd, me.task_id, status
    );
    sex_pdx::task_finish(status as u64)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    sex_pdx::task_finish(3)
}
