// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The Leeloo keychain (`sex_config::keychain`): Files keeps the store and is the only
//! one that reads values. An app's AUTHORIZE becomes a one-use grant for the network
//! service, sent on Files' own route to it, so the value goes into the app's request on
//! the wire without passing through the app. Sealing and opening files happen here too,
//! under keys that never leave Files.
extern crate alloc;
use alloc::vec::Vec;
use sex_config::keychain::{self as k, Caller, Host, Keychain};

struct Own;
impl Host for Own {
    fn read(&mut self, path: &str, max: usize) -> Option<Vec<u8>> {
        let size = crate::fs_service::own_size(path.as_bytes())? as usize;
        if size > max { return None; }
        let mut out = alloc::vec![0u8; size];
        let n = crate::fs_service::read_own_at(path.as_bytes(), 0, &mut out)?;
        out.truncate(n);
        Some(out)
    }
    fn write(&mut self, path: &str, data: &[u8]) -> bool { crate::fs_service::replace_own(path.as_bytes(), data) }
    fn size(&mut self, path: &str) -> Option<u64> { crate::fs_service::own_size(path.as_bytes()) }
    fn read_at(&mut self, path: &str, at: u64, out: &mut [u8]) -> Option<usize> { crate::fs_service::read_own_at(path.as_bytes(), at, out) }
    fn write_at(&mut self, path: &str, at: u64, data: &[u8]) -> bool { crate::fs_service::write_own_at(path.as_bytes(), at, data) }
    fn remove(&mut self, path: &str) { crate::fs_service::remove_own(path.as_bytes()) }
    fn random(&mut self) -> [u8; 16] { crate::password_store::random16() }
    fn now(&mut self) -> u64 { sex_pdx::civil_time_ms().map(|ms| ms / 1000).unwrap_or(0) }
    fn grant(&mut self, a0: u64, a1: u64, a2: u64) -> bool {
        // Never waits: the network service takes grants in order and answers none.
        for _ in 0..64 {
            match sex_pdx::pdx_call(k::NET_SLOT, k::NET_OP, a0, a1, a2) {
                (0, _) => return true,
                (sex_pdx::ERR_SERVICE_NOT_READY, _) => sex_pdx::sys_yield(),
                _ => return false,
            }
        }
        false
    }
}

static mut KEYCHAIN: Keychain = Keychain::new();

/// Serves one request; the reply word, or None for a PUT (which gets none).
pub fn handle(caller: u32, task: u32, arg0: u64, arg1: u64) -> Option<u64> {
    let mut name = [0u8; sex_pdx::program_store::DATA.len() + 64];
    let n = crate::fs_service::program_name(caller, |p| { let n = p.len().min(64); name[..n].copy_from_slice(&p[..n]); n });
    let who = Caller { pd: caller, task, program: n.map(|n| &name[..n]) };
    let word = unsafe { (*core::ptr::addr_of_mut!(KEYCHAIN)).serve(&mut Own, who, arg0, arg1) }?;
    let (status, value) = k::decode_reply(word).unwrap_or((0xFF, 0));
    let verb = sex_config::wire::decode_request(arg0).map_or(0, |(v, _)| v);
    // Never a name, a value or a path: only what was asked and how it went.
    sex_pdx::serial_record!("[files.keychain] caller={} verb={} status={} value={}", caller, verb, status, value);
    Some(word)
}

/// A program row's run ended: what it staged or was sealing goes.
pub fn retire(caller: u32) { unsafe { (*core::ptr::addr_of_mut!(KEYCHAIN)).retire(caller) } }
