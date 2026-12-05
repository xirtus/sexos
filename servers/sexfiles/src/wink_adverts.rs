// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Wink adverts from Cufflinks, kept in memory for Tatami and the lock screen's helper
//! (`sex_pdx::wink_advert`, `sex_pdx::wink_lock`). Never written to disk, never logged.
use sex_pdx::wink_advert::{Adverts, Caller};

static mut ADVERTS: Adverts = Adverts::new();

/// One request; the word to reply with (none for PUT).
pub fn handle(caller: u32, arg0: u64, arg1: u64) -> Option<u64> {
    let who = if caller == sex_pdx::bt_hci::CUFFLINKS_PD { Caller::Cufflinks }
        else if caller == sex_pdx::shell_ready::SHELL_PD_ID || crate::fs_service::program_is(caller, b"tatami")
            || crate::fs_service::program_is(caller, sex_pdx::wink_lock::HELPER) { Caller::Reader }
        else { Caller::Other };
    let adverts = unsafe { &mut *core::ptr::addr_of_mut!(ADVERTS) };
    adverts.handle(who, arg0, arg1, sex_pdx::get_ticks())
}
