// SPDX-License-Identifier: GPL-3.0-only
//! Makes loom-checkable copies of the kernel's lock-free queues. Loom needs its own
//! atomics, which have no `const fn new`, so each copy swaps `core::sync::atomic` for
//! `crate::shim::atomic`, drops `const` from `new`, builds `[const { .. }; N]` arrays
//! with `core::array::from_fn`, and leaves out the in-file unit tests. The ring's
//! payload `UnsafeCell` becomes a loom-tracked cell. Every rewrite
//! must apply: if the kernel source drifts, this fails loudly instead of checking a
//! different algorithm.
use std::{env, fs, path::PathBuf};

fn rewrite(src: &str, name: &str, extra: &[(&str, &str)], arrays_expected: bool) -> String {
    let mut out = src.split("#[cfg(test)]").next().unwrap().to_string();
    let must = |out: &mut String, from: &str, to: &str| {
        assert!(out.contains(from), "{name}: kernel source changed, `{from}` not found; update fuzz/models/build.rs");
        *out = out.replace(from, to);
    };
    must(&mut out, "core::sync::atomic", "crate::shim::atomic");
    for (from, to) in extra { must(&mut out, from, to); }
    // Spin loops must yield to loom, or a spinning thread starves the one it waits on.
    out = out.replace("core::hint::spin_loop()", "crate::shim::spin_loop()");
    out = out.replace("pub const fn new()", "pub fn new()");
    let mut arrays = 0;
    while let Some(start) = out.find("[const {") {
        let close = out[start..].find("}; ").map(|e| start + e).unwrap_or_else(|| panic!("{name}: unterminated [const {{ .. }}; N]"));
        let end = out[close..].find(']').map(|e| close + e).unwrap();
        let body = out[start + "[const {".len()..close].to_string();
        out.replace_range(start..end + 1, &format!("core::array::from_fn(|_| {{{body}}})"));
        arrays += 1;
    }
    assert!(!arrays_expected || arrays > 0, "{name}: no [const {{ .. }}; N] array found; update fuzz/models/build.rs");
    // Inner doc comments cannot follow `mod x {` once included.
    out.lines().map(|l| l.replacen("//!", "//", 1)).collect::<Vec<_>>().join("\n")
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(loom)");
    println!("cargo:rustc-check-cfg=cfg(kani)");
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    // Compile the production timer functions against host fixtures. Bound each slice
    // by item declarations so a moved or renamed boundary requires inspection.
    for (module, first, end) in [
        ("program_workers", "fn wake_at(", "/// Syscall 83. May not return"),
        ("program_records", "pub fn armed(", "fn reap()"),
    ] {
        let path = root.join(format!("kernel/src/{module}.rs"));
        println!("cargo:rerun-if-changed={}", path.display());
        let source = fs::read_to_string(path).unwrap();
        let start = source.find(first).expect("missing timer entry");
        let (functions, _) = source[start..].split_once(end).expect("missing timer boundary");
        fs::write(out.join(format!("{module}_timer.rs")), functions).unwrap();
    }
    // Keep production bodies intact while substituting host boundaries. The syscall
    // wrapper omits SPAWN, CORES and TLS, which require a kernel address space.
    let slice = |file: &str, pieces: &[(&str, &str)], output: &str| {
        let source = fs::read_to_string(root.join(format!("kernel/src/{file}.rs"))).unwrap();
        let mut body = String::new();
        for &(first, end) in pieces {
            let start = source.find(first).unwrap_or_else(|| panic!("{file}: missing {first}"));
            let tail = &source[start..];
            let part = if end.is_empty() { tail } else { tail.split_once(end).unwrap_or_else(|| panic!("{file}: missing {end}")).0 };
            body.push_str(part);
        }
        fs::write(out.join(output), body).unwrap();
    };
    slice("program_records", &[("const REAP_PER_TICK:", "const WHEEL_SLOTS:"), ("fn stop(", "fn census("), ("fn reap()", "/// How deep"),
          ("fn evict()", "/// Copy into")], "record_lifecycle.rs");
    slice("program_workers", &[("fn dead(", "/// The core for"), ("fn worker_row(", "/// A live worker"),
          ("pub fn end(", "fn wake_at("), ("pub fn call(", "        t::SPAWN =>"),
          ("        t::EXIT =>", "        t::TLS =>"), ("        t::WAKE =>", "")],
          "worker_lifecycle.rs");

    for (file, name, signature) in [
        ("interrupts", "interrupt_timer", "\npub extern \"C\" fn timer_interrupt_handler("),
        ("interrupts", "register_irq_route", "\npub fn register_irq_route("),
        ("interrupts", "route_interrupt", "\nfn route_interrupt("),
        ("interrupts", "wake_input_listener", "\nfn wake_input_listener("),
        ("scheduler", "poll_self_wait_deadlines", "\npub fn poll_self_wait_deadlines("),
        ("scheduler", "unpark_thread", "\npub fn unpark_thread("),
    ] {
        write_host_function(
            &root.join(format!("kernel/src/{file}.rs")),
            &out.join(format!("{name}.rs")),
            signature,
        );
    }
    // The ring's payload cell becomes a loom-tracked cell, so a producer write that
    // is not ordered before the consumer's read is reported as a causality violation.
    let ring_cell: &[(&str, &str)] = &[("use core::cell::UnsafeCell;", "use crate::shim::cell::UnsafeCell;")];
    // IPC v2: the endpoint queue's cell is loom-tracked too. The notification copy
    // stops before IrqRoutes, whose `[EMPTY; LINES]` needs a const atomic.
    let endpoint: &[(&str, &str)] = &[("use core::cell::UnsafeCell;", "use crate::shim::cell::UnsafeCell;"),
                                      ("core::hint::spin_loop();", "crate::shim::spin_loop();")];
    let notification: &[(&str, &str)] = &[("#[derive(Clone, Copy, Debug, PartialEq, Eq)]\npub enum BindError", "#[cfg(any())]\nmod irq_routes_left_out {\n#[derive(Clone, Copy, Debug, PartialEq, Eq)]\npub enum BindError")];
    // Authority v2: tables shrunk to a few slots and objects so loom can explore
    // them; the global OBJECTS static (no const atomics under loom) is left out and
    // a loom constructor replaces the zeroed-heap one.
    let table: &[(&str, &str)] = &[("use crate::capability::", "use super::capability::"),
                                   ("pub const MAX_OBJECTS: usize = 4096;", "pub const MAX_OBJECTS: usize = 4;"),
                                   ("pub const MAX_INCARNATIONS: usize = 1024;", "pub const MAX_INCARNATIONS: usize = 2;"),
                                   ("pub const SLOT_COUNT: usize = 1024;", "pub const SLOT_COUNT: usize = 4;"),
                                   ("pub static OBJECTS: Generations = Generations::new();", ""),
                                   ("core::hint::spin_loop();", "crate::shim::spin_loop();")];
    // Scheduler custody word and timed-wait deadlines (kernel pass 2, K6). The BOOT
    // inventory's `[const { .. }; N]` has no space, so it is rewritten here.
    // `Deadline::cancel` stores 0. Loom over-approximates a plain store racing another
    // thread's compare-exchange: it lets that exchange's write land after the store,
    // although the exchange read the value from before it, which C11 forbids (and a
    // timer would appear to erase the owner's next arm). A swap is ordered the same way
    // under C11 and loom models it exactly, so the loom copy cancels with a swap.
    let self_wait: &[(&str, &str)] = &[("[const{AtomicPtr::new(core::ptr::null_mut())};N]", "core::array::from_fn(|_|AtomicPtr::new(core::ptr::null_mut()))"),
                                       ("pub fn cancel(&self){self.at.store(0,Ordering::Release);}", "pub fn cancel(&self){self.at.swap(0,Ordering::AcqRel);}")];
    // The EXITS epoch (K2c) is a housekeeping hint, not custody: loom has no const
    // atomics for a static, so the loom copy keeps it as a plain std atomic.
    let ownership: &[(&str, &str)] = &[("pub static EXITS: AtomicU64 = AtomicU64::new(0);",
                                        "pub static EXITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);"),
                                       ("use crate::shim::atomic::{AtomicU32, AtomicU64, Ordering};", "use crate::shim::atomic::{AtomicU32, Ordering};")];
    for (file, name, extra, arrays) in [("kernel/src/scheduler_queue.rs", "scheduler_queue", &[][..], true),
                                        ("kernel/src/task_ownership.rs", "task_ownership", ownership, false),
                                        ("kernel/src/self_wait.rs", "self_wait", self_wait, false),
                                        ("kernel/src/ipc_ring.rs", "ipc_ring", ring_cell, true),
                                        ("kernel/src/ipc_v2/endpoint.rs", "endpoint", endpoint, false),
                                        ("kernel/src/ipc_v2/notification.rs", "notification", notification, false),
                                        ("kernel/src/capability_table.rs", "capability_table", table, true)] {
        let path = root.join(file);
        println!("cargo:rerun-if-changed={}", path.display());
        let src = fs::read_to_string(&path).unwrap();
        let mut text = rewrite(&src, name, extra, arrays);
        if name == "notification" { text.push_str("\n}\n"); }
        if name == "capability_table" { text.push_str(LOOM_TABLE); }
        fs::write(out.join(format!("loom_{name}.rs")), text).unwrap();
    }
    // The inbox for Kani's proofs with ids free in every bit: the same code with room
    // for 4 callers, 4 requests and 2 answers. At full size a symbolic caller writes its
    // entry through a symbolic offset into 14 KiB of state, and CBMC runs a 16 GiB
    // runner out of memory within two minutes.
    let path = root.join("kernel/src/ipc_v2/inbox.rs");
    println!("cargo:rerun-if-changed={}", path.display());
    let mut text = fs::read_to_string(&path).unwrap();
    for (from, to) in [("pub const MESSAGES: usize = 256;", "pub const MESSAGES: usize = 4;"),
                       ("pub const REPLIES: usize = 16;", "pub const REPLIES: usize = 2;"),
                       ("pub const CALLERS: usize = 128;", "pub const CALLERS: usize = 4;")] {
        assert!(text.contains(from), "inbox: kernel source changed, `{from}` not found; update fuzz/models/build.rs");
        text = text.replace(from, to);
    }
    fs::write(out.join("kani_inbox.rs"), text.lines().map(|l| l.replacen("//!", "//", 1)).collect::<Vec<_>>().join("\n")).unwrap();
}

/// Copy a whole top-level function, whose closing brace is unindented. Its
/// hardware interfaces are supplied by the host test.
fn write_host_function(source: &std::path::Path, out: &std::path::Path, prefix: &str) {
    println!("cargo:rerun-if-changed={}", source.display());
    let text = fs::read_to_string(source).unwrap();
    let mut matches = text.match_indices(prefix);
    let (start, _) = matches.next().unwrap_or_else(|| panic!("missing host function: {prefix}"));
    assert!(matches.next().is_none(), "ambiguous host function: {prefix}");
    let function = &text[start + 1..];
    let end = function.find("\n}").unwrap_or_else(|| panic!("no closing brace: {prefix}")) + 2;
    fs::write(out, &function[..end]).unwrap();
}

/// Loom atomics cannot be zero bytes from the heap, so the loom copy builds its table
/// field by field: the same empty, unsealed state `new_boxed` makes.
const LOOM_TABLE: &str = "
impl CapabilityTable {
    pub fn loom_new() -> Self {
        Self {
            slots: core::array::from_fn(|_| Slot { head: AtomicU64::new(0), a: AtomicU64::new(0), b: AtomicU64::new(0), c: AtomicU64::new(0) }),
            next_slot: AtomicU32::new(0),
            sealed: AtomicBool::new(false),
        }
    }
}
";
