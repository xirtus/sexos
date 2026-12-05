// SPDX-License-Identifier: GPL-3.0-only
//! Bench: times the operations real programs lean on, so SexOS can be measured against
//! itself over time and against Linux on the same machine (tools/bench/linux holds the
//! same tests as a Linux program). `run bench`. Each result is cycles per operation
//! from the time-stamp counter, written to serial as `[bench] name=... cycles=...`.
#![no_std]
#![no_main]

extern crate alloc;
use alloc::vec::Vec;
use core::fmt::Write as _;
use sex_app::{files, Event, Window};
use sex_pdx::program_memory as memory;
mod idle;
mod ipc2;
mod large_read;
mod tcp;

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    sex_pdx::serial_record!("[bench.fatal] {}", info);
    sex_pdx::task_finish(1);
}

fn tsc() -> u64 { unsafe { core::arch::x86_64::_rdtsc() } }

struct Report { text: alloc::string::String }
impl Report {
    fn add(&mut self, name: &str, ops: u64, cycles: u64, unit: &str) {
        let per = cycles / ops.max(1);
        sex_pdx::serial_record!("[bench] name={} ops={} cycles={} per={}", name, ops, per, unit);
        let _ = writeln!(self.text, "{:<14} {:>12} cycles per {}", name, per, unit);
    }
}

const MIB: usize = 1024 * 1024;
const FILE: &[u8] = b"bench.dat";

fn run(window: &mut Window, r: &mut Report) -> Result<(), &'static str> {
    // A system call that does nothing (40 only answers 0): the cost of entering the
    // kernel. Then one that does a little: asking how much memory the run holds.
    let n = 20_000;
    let t = tsc();
    for _ in 0..n { unsafe { core::arch::asm!("syscall", inlateout("rax") 40u64 => _, out("rcx") _, out("r11") _, options(nostack)); } }
    r.add("null_syscall", n, tsc() - t, "call");
    let t = tsc();
    for _ in 0..n { let _ = memory::grow(0); }
    r.add("memory_query", n, tsc() - t, "call");

    // Giving the processor away and getting it back.
    let n = 2_000;
    let t = tsc();
    for _ in 0..n { sex_pdx::sys_yield(); }
    r.add("yield", n, tsc() - t, "yield");

    // Memory: allocate and touch 32 MiB, then copy 8 MiB a few times.
    let t = tsc();
    let mut big: Vec<u8> = Vec::new();
    big.try_reserve_exact(32 * MIB).map_err(|_| "no 32 MiB")?;
    big.resize(32 * MIB, 1);
    r.add("alloc_touch", 32, tsc() - t, "MiB");
    let mut copy: Vec<u8> = alloc::vec![0u8; 8 * MIB];
    let t = tsc();
    for i in 0..4 { copy.copy_from_slice(&big[i * MIB..i * MIB + 8 * MIB]); }
    r.add("memcpy", 32, tsc() - t, "MiB");
    if copy[0] != 1 { return Err("copy lost data"); }
    drop(copy);

    // Files: write 4 MiB, make it durable, read it back, and ask its size many times.
    let data = &big[..4 * MIB];
    let t = tsc();
    files::write(window, FILE, data).map_err(|_| "write failed")?;
    files::sync(window).map_err(|_| "sync failed")?;
    r.add("file_write", 4, tsc() - t, "MiB");
    let mut back: Vec<u8> = alloc::vec![0u8; 4 * MIB];
    let t = tsc();
    let got = files::read(window, FILE, &mut back).map_err(|_| "read failed")?;
    r.add("file_read", 4, tsc() - t, "MiB");
    if got != 4 * MIB || back != data { return Err("file came back different"); }
    // 4 KiB reads at scattered places in the file: the latency of one small read.
    let n = 256;
    let mut block = [0u8; 4096];
    let t = tsc();
    for i in 0..n { let at = ((i * 7919) % 1024) as u64 * 4096; if files::read_at(window, FILE, at, &mut block) != Ok(4096) { return Err("short 4 KiB read"); } }
    r.add("file_read_4k", n, tsc() - t, "read");
    let n = 500;
    let t = tsc();
    for _ in 0..n { if files::size(window, FILE) != Ok(4 * MIB as u64) { return Err("wrong size"); } }
    r.add("file_stat", n, tsc() - t, "call");
    // Answers come from Files' cache in this run's region until the file changes: a
    // change must never leave an old answer behind.
    files::write(window, FILE, &data[..4096]).map_err(|_| "rewrite failed")?;
    if files::size(window, FILE) != Ok(4096) { return Err("stale size after a write"); }
    // File create latency: 64 empty files created via Files, then cleaned up outside the timer.
    let n = 64u64;
    let t = tsc();
    for i in 0..n {
        let name = [b'c', b'0' + ((i / 10) as u8), b'0' + ((i % 10) as u8)];
        files::create(window, &name).map_err(|_| "create failed")?;
    }
    r.add("file_create", n, tsc() - t, "call");
    for i in 0..n {
        let name = [b'c', b'0' + ((i / 10) as u8), b'0' + ((i % 10) as u8)];
        let _ = files::remove(window, &name);
    }

    // A call to a service and its reply (Files answers PING at once): the IPC round
    // trip, against a Linux pipe round trip between two processes. After the file
    // tests, so Files already knows this run.
    // Files keeps polling while a write waits to be committed; make it durable first so
    // the trips measure the call path, not that.
    files::sync(window).map_err(|_| "sync failed")?;
    let n = 2_000;
    let t = tsc();
    for _ in 0..n { files::ping(window).map_err(|_| "ping failed")?; }
    r.add("ipc_roundtrip", n, tsc() - t, "trip");
    Ok(())
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let mut window = Window::open();
    window.title(b"Bench");
    // `run bench spin`: keep the CPU busy without a system call for a while, to
    // show that input and display still get to run (scheduler latency classes).
    let mut args = [0u8; sex_pdx::fs::ARGS_MAX];
    let args = files::args(&mut window, &mut args);
    if args == b"read-large" {
        let report = match large_read::run(&mut window) {
            Ok(report) => {
                sex_pdx::serial_record!("[bench.large.done] target={} task={}", window.target, window.task);
                report
            }
            Err(why) => {
                sex_pdx::serial_record!("[bench.large.fail] target={} task={} why={}", window.target, window.task, why);
                alloc::format!("Large read failed: {}\nF11 closes.\n", why)
            }
        };
        window.show(report.as_bytes());
        loop { if let Event::Close = window.next() { window.close() } }
    }
    if args == b"tcp" {
        let text = match tcp::run(&mut window) {
            Ok((cycles, ms, mib_s_x100)) => {
                sex_pdx::serial_record!("[bench.tcp.done] target={} task={}", window.target, window.task);
                alloc::format!(
                    "Loopback TCP: {}.{:02} MiB/s ({} ms, {} cycles/MiB). F11 closes.\n",
                    mib_s_x100 / 100,
                    mib_s_x100 % 100,
                    ms,
                    cycles
                )
            }
            Err(why) => {
                sex_pdx::serial_record!("[bench.tcp.fail] target={} task={} why={}", window.target, window.task, why);
                alloc::format!("Loopback TCP failed: {}\nF11 closes.\n", why)
            }
        };
        window.show(text.as_bytes());
        loop { if let Event::Close = window.next() { window.close() } }
    }
    if args == b"idle" {
        let text = match idle::run(&mut window) {
            Ok((ms, cores, idle_pct_x10)) => {
                sex_pdx::serial_record!("[bench.idle.done] target={} task={}", window.target, window.task);
                alloc::format!(
                    "Idle ({} ms, {} cores): {}.{}% idle. F11 closes.\n",
                    ms,
                    cores,
                    idle_pct_x10 / 10,
                    idle_pct_x10 % 10
                )
            }
            Err(why) => {
                sex_pdx::serial_record!("[bench.idle.fail] target={} task={} why={}", window.target, window.task, why);
                alloc::format!("Idle probe failed: {}\nF11 closes.\n", why)
            }
        };
        window.show(text.as_bytes());
        loop { if let Event::Close = window.next() { window.close() } }
    }
    if args == b"ipc2" {
        let text = match ipc2::run() {
            Ok(rows) => {
                for (name, ops, cycles) in rows { sex_pdx::serial_record!("[bench] name={} ops={} cycles={} per=trip", name, ops, cycles / ops); }
                sex_pdx::serial_record!("[bench.ipc2.done] target={} task={}", window.target, window.task);
                "IPC v2 checked. F11 closes.\n"
            }
            Err(why) => { sex_pdx::serial_record!("[bench.ipc2.fail] target={} task={} why={}", window.target, window.task, why); "IPC v2 failed. F11 closes.\n" }
        };
        window.show(text.as_bytes());
        loop { if let Event::Close = window.next() { window.close() } }
    }
    if args == b"spin" || args.starts_with(b"spin ") {
        // `spin N`: about N billion TSC cycles instead of twenty.
        let billions = core::str::from_utf8(&args[4..]).ok().and_then(|t| t.trim().parse::<u64>().ok()).unwrap_or(20).clamp(1, 600);
        sex_pdx::serial_record!("[bench.spin.start] target={} task={}", window.target, window.task);
        let (t, mut x) = (tsc(), 1u64);
        while tsc() - t < billions * 1_000_000_000 { for _ in 0..1000 { x = core::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1)); } }
        sex_pdx::serial_record!("[bench.spin.done] target={} task={} x={}", window.target, window.task, x & 1);
        window.show(b"Spun. F11 closes.\n");
        loop { if let Event::Close = window.next() { window.close() } }
    }
    let mut report = Report { text: alloc::string::String::new() };
    let _ = writeln!(report.text, "Bench. F11 closes.\n");
    match run(&mut window, &mut report) {
        Ok(()) => sex_pdx::serial_record!("[bench.done] target={} task={}", window.target, window.task),
        Err(why) => {
            sex_pdx::serial_record!("[bench.fail] target={} task={} why={}", window.target, window.task, why);
            let _ = writeln!(report.text, "\nFailed: {}", why);
        }
    }
    window.show(report.text.as_bytes());
    loop { if let Event::Close = window.next() { window.close() } }
}
