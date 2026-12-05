//! `gpu nvk add-one`: the first client-driven RTX 3070 shader. Spindle asks the
//! GPU service (PD 53, route slot SWEEP_SLOT) to create its one compute context,
//! dispatch the pinned Mesa add-one fixture and report completion. Only builds of
//! sexgpu-nv with `nvk-submit-service` accept it; others answer unavailable.
use crate::Scrollback;
use sex_pdx::nvidia_gpu::{submit as s, GPU_PD, SWEEP_SLOT};

const TIMEOUT_MS: u64 = 3000;

struct Text { buf: [u8; 160], len: usize }
impl core::fmt::Write for Text {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let take = s.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + take].copy_from_slice(&s.as_bytes()[..take]);
        self.len += take;
        Ok(())
    }
}
macro_rules! say { ($sb:expr, $($arg:tt)*) => {{
    let mut t = Text { buf: [0; 160], len: 0 };
    let _ = core::fmt::Write::write_fmt(&mut t, format_args!($($arg)*));
    $sb.push(&t.buf[..t.len.min(110)]);
}}}

fn name(word: u64) -> &'static str {
    match word {
        s::INVALID => "invalid",
        s::UNAVAILABLE => "unavailable",
        s::BUSY => "busy",
        s::LOST => "lost",
        _ => "ok",
    }
}

/// One request and the GPU service's one-word reply, other inbox traffic skipped.
fn call(op: u64, a0: u64, a1: u64) -> Result<u64, &'static str> {
    let deadline = sex_pdx::get_ticks().saturating_add(TIMEOUT_MS);
    let mut cur = sex_pdx::ipc_recv::pdx_call_recv(SWEEP_SLOT, s::OP, op, a0, a1).map_err(|_| "no_route")?;
    loop {
        if let Some(m) = cur {
            if m.type_id == 1 && m.caller_pd == GPU_PD { return Ok(m.arg0); }
        }
        if sex_pdx::get_ticks() > deadline { return Err("timeout"); }
        cur = sex_pdx::pdx_try_listen_raw(0);
        if cur.is_none() { sex_pdx::sys_yield(); }
    }
}

pub fn command(args: &[u8], sb: &mut Scrollback) {
    if args != b"add-one" {
        sb.push(b"Usage: gpu nvk add-one   (needs the NVIDIA boot with the NVK submit service)");
        return;
    }
    let started = sex_pdx::get_ticks();
    let handle = match call(s::CREATE, s::VERSION, 0) {
        Ok(h) if name(h) == "ok" && h != 0 => h,
        Ok(h) => { say!(sb, "gpu nvk: create refused ({})", name(h)); return; }
        Err(e) => { say!(sb, "gpu nvk: create failed ({})", e); return; }
    };
    let point = match call(s::DISPATCH, handle, s::MESA_ADD_ONE) {
        Ok(p) if p == s::POINT => p,
        Ok(p) => { say!(sb, "gpu nvk: dispatch refused ({} {:#x})", name(p), p); return; }
        Err(e) => { say!(sb, "gpu nvk: dispatch failed ({})", e); return; }
    };
    let deadline = sex_pdx::get_ticks().saturating_add(TIMEOUT_MS);
    loop {
        match call(s::POLL, handle, point) {
            Ok(1) => {
                let ms = sex_pdx::get_ticks().saturating_sub(started);
                sex_pdx::serial_record!("[spindle.gpu.nvk] add_one=complete handle={:#x} point={} ms={}", handle, point, ms);
                say!(sb, "RTX 3070 ran the add-one shader for Spindle: complete in {} ms.", ms);
                return;
            }
            Ok(0) if sex_pdx::get_ticks() < deadline => sex_pdx::sys_yield(),
            Ok(w) => {
                sex_pdx::serial_record!("[spindle.gpu.nvk] add_one=stopped reply={:#x}", w);
                say!(sb, "gpu nvk: not complete ({} {:#x}); `hw mesa_add_one` has the service's receipts.", name(w), w);
                return;
            }
            Err(e) => { say!(sb, "gpu nvk: poll failed ({})", e); return; }
        }
    }
}
