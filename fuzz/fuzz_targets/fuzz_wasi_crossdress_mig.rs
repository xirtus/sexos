// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../crates/sex-crossdress/src/epoll_uring_shim.rs"]
mod epoll_uring_shim;

#[allow(dead_code)]
#[path = "../../crates/sex-crossdress/src/futex_signals.rs"]
mod futex_signals;

#[allow(dead_code)]
#[path = "../../apps/settings/src/os_migrator.rs"]
mod os_migrator;

use epoll_uring_shim::{
    EpollCtl, EpollFlags, EpollTable, EventFd, IoUringShim, SocketEnd, SocketPair, Sqe, SqeOp,
    TimerFd, IOSQE_IO_DRAIN, IOSQE_IO_HARDLINK, IOSQE_IO_LINK,
};
use futex_signals::{
    CollarJail, FutexTable, SigAction, SigAltStack, SigHandler, SigHow, SignalFd, SignalSet,
    SignalTable, FUTEX_BITSET_MATCH_ANY, SA_NODEFER, SA_ONSTACK, SA_RESETHAND, SA_RESTART,
    SA_SIGINFO, SIGKILL, SIGSTOP,
};
use os_migrator::{OsMigrator, SshImportOptions};
use sex_wasm::component_model::{
    align_to, discriminant_size, lift, lower, lower_alloc, CanonMemory, CanonType, CanonVal,
    ResourceRep, ResourceTable, ResourceTypeId,
};
use sex_wasm::wasi_preview2::{
    normalize_jailed_path, DirPerms, InputStream, OpenFlags, OutputStream, WallDatetime, WasiClock,
    WasiCtx, WasiPollable, WasiRandom, WasiStream,
};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_u16(&mut self) -> u16 {
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_u64(&mut self) -> u64 {
        let lo = self.next_u32() as u64;
        let hi = self.next_u32() as u64;
        lo | (hi << 32)
    }

    fn next_ascii_string(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len.max(1) + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = self.next_u8();
            let ch = match b % 44 {
                0..=25 => (b'a' + (b % 26)) as char,
                26..=35 => (b'0' + (b % 10)) as char,
                36 => '/',
                37 => '.',
                38 => '_',
                39 => '-',
                40 => '\\',
                41 => ' ',
                42 => ':',
                _ => '\0',
            };
            s.push(ch);
        }
        s
    }

    fn next_bytes(&mut self, max_len: usize) -> Vec<u8> {
        let len = (self.next_u8() as usize) % (max_len.max(1) + 1);
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.next_u8());
        }
        out
    }

    fn remaining(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }
}

fn fuzz_wasi_preview2(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. Direct path-jail normalization with security invariants.
    for _ in 0..6 {
        let raw_path = cur.next_ascii_string(48);
        if let Ok(norm) = normalize_jailed_path(&raw_path) {
            assert!(!norm.is_empty());
            assert!(!norm.starts_with('/'));
            assert!(!norm.contains('\0'));
            assert!(!norm.contains('\\'));
            assert!(norm.split('/').all(|seg| seg != ".." && seg != "."));
        }
    }
    let lossy_path = String::from_utf8_lossy(&data[..data.len().min(96)]);
    if let Ok(norm) = normalize_jailed_path(&lossy_path) {
        assert!(!norm.starts_with('/') && !norm.contains('\0') && !norm.contains('\\'));
    }

    // 2. WasiClock + WasiRandom + WasiCtx stateful operations.
    let mut clock = WasiClock::new(
        cur.next_u64() % 1_000_000_000,
        WallDatetime::new(cur.next_u64() % 2_000_000_000, cur.next_u32()),
    )
    .with_resolution_ns((cur.next_u16() as u64).max(1));
    clock.advance_ns(cur.next_u32() as u64);
    let _ = clock.monotonic_now();
    let _ = clock.wall_now();

    let mut rng = WasiRandom::deterministic(cur.next_u64()).with_max_bytes(256);
    let _ = rng.get_random_u64();
    let _ = rng.insecure_seed();
    let _ = rng.get_random_bytes((cur.next_u16() as usize) % 300);

    let mut ctx = WasiCtx::new(clock, rng);
    let _ = ctx.allow_env("HOME", "/home/guest");
    let _ = ctx.allow_env(cur.next_ascii_string(12), cur.next_ascii_string(16));
    let _ = ctx.get_environment();
    let _ = ctx.get_env("HOME");
    let _ = ctx.set_arguments([cur.next_ascii_string(12), cur.next_ascii_string(12)]);
    let _ = ctx.get_arguments();
    let _ = ctx.set_initial_cwd(Some(cur.next_ascii_string(24)));
    let _ = ctx.initial_cwd();

    let preopen_id = Some(ctx.add_preopen(
        "/sandbox",
        "/jail/sandbox",
        if cur.next_bool() {
            DirPerms::READ_WRITE
        } else {
            DirPerms::READ_ONLY
        },
    ));

    let in_id = ctx.add_input_stream(InputStream::from_bytes(&cur.next_bytes(32), 64));
    let out_id = ctx.add_output_stream(OutputStream::new(64));
    let mut pollables = Vec::new();
    pollables.push(ctx.add_pollable(WasiPollable::AlwaysReady));
    pollables.push(ctx.subscribe_duration(cur.next_u32() as u64));
    if let Ok(p) = ctx.subscribe_input_stream(in_id) {
        pollables.push(p);
    }
    if let Ok(p) = ctx.subscribe_output_stream(out_id) {
        pollables.push(p);
    }

    let ops = ((cur.next_u8() as usize) % 24) + 1;
    for _ in 0..ops {
        match cur.next_u8() % 8 {
            0 => {
                if let Ok(s) = ctx.input_stream_mut(in_id) {
                    let _ = s.push_host_bytes(&cur.next_bytes(16));
                    let _ = s.read((cur.next_u8() as usize) % 24);
                    let _ = s.skip((cur.next_u8() as usize) % 8);
                    let _ = s.available();
                    let _ = s.is_ready();
                }
            }
            1 => {
                if let Ok(s) = ctx.output_stream_mut(out_id) {
                    let _ = s.check_write();
                    let _ = s.write(&cur.next_bytes(20));
                    let _ = s.flush();
                    let _ = s.drain_host_bytes((cur.next_u8() as usize) % 24);
                    let _ = s.buffered();
                    let _ = s.is_ready();
                }
            }
            2 => {
                let _ = ctx.poll_list(&pollables);
                for &p in &pollables {
                    let _ = ctx.pollable_ready(p);
                }
            }
            3 => {
                if let Some(pid) = preopen_id {
                    if let Ok(po) = ctx.preopen_mut(pid) {
                        let rel = cur.next_ascii_string(24);
                        let _ = po.seed_file(&rel, cur.next_bytes(16));
                        let _ = po.resolve_path(&rel);
                        let _ = po.read_file(&rel);
                        let _ = po.write_file(&rel, cur.next_bytes(16));
                    }
                }
            }
            4 => {
                if let Some(pid) = preopen_id {
                    if let Ok(po) = ctx.preopen_mut(pid) {
                        let rel = cur.next_ascii_string(24);
                        let flags = match cur.next_u8() % 3 {
                            0 => OpenFlags::READ,
                            1 => OpenFlags::WRITE_CREATE,
                            _ => OpenFlags::READ_WRITE_CREATE,
                        };
                        let _ = po.open_at(&rel, flags);
                    }
                }
            }
            5 => {
                let id = ctx.add_stream(WasiStream::Input(InputStream::new(16)));
                let _ = ctx.stream(id);
                let _ = ctx.drop_stream(id);
            }
            6 => {
                let p = ctx.subscribe_instant(cur.next_u64() % 2_000_000_000);
                let _ = ctx.pollable_ready(p);
                let _ = ctx.drop_pollable(p);
            }
            _ => {
                let status = if cur.next_bool() {
                    Ok(())
                } else {
                    Err((cur.next_u8() as i32) % 128)
                };
                ctx.exit(status);
            }
        }
    }
    let _ = ctx.preopens();
}

fn build_canon_type(cur: &mut ByteCursor<'_>, depth: usize) -> CanonType {
    if depth >= 3 {
        return match cur.next_u8() % 6 {
            0 => CanonType::Bool,
            1 => CanonType::U8,
            2 => CanonType::U32,
            3 => CanonType::S64,
            4 => CanonType::Char,
            _ => CanonType::String,
        };
    }
    match cur.next_u8() % 12 {
        0 => CanonType::Bool,
        1 => CanonType::U8,
        2 => CanonType::U16,
        3 => CanonType::U32,
        4 => CanonType::U64,
        5 => CanonType::F32,
        6 => CanonType::Char,
        7 => CanonType::String,
        8 => CanonType::List(Box::new(build_canon_type(cur, depth + 1))),
        9 => CanonType::Option(Box::new(build_canon_type(cur, depth + 1))),
        10 => CanonType::Record(vec![
            build_canon_type(cur, depth + 1),
            build_canon_type(cur, depth + 1),
        ]),
        _ => CanonType::Result {
            ok: Some(Box::new(build_canon_type(cur, depth + 1))),
            err: Some(Box::new(CanonType::U32)),
        },
    }
}

fn build_canon_val(cur: &mut ByteCursor<'_>, ty: &CanonType, depth: usize) -> CanonVal {
    match ty {
        CanonType::Bool => CanonVal::Bool(cur.next_bool()),
        CanonType::U8 => CanonVal::U8(cur.next_u8()),
        CanonType::S8 => CanonVal::S8(cur.next_u8() as i8),
        CanonType::U16 => CanonVal::U16(cur.next_u16()),
        CanonType::S16 => CanonVal::S16(cur.next_u16() as i16),
        CanonType::U32 => CanonVal::U32(cur.next_u32()),
        CanonType::S32 => CanonVal::S32(cur.next_u32() as i32),
        CanonType::U64 => CanonVal::U64(cur.next_u64()),
        CanonType::S64 => CanonVal::S64(cur.next_u64() as i64),
        CanonType::F32 => CanonVal::F32(f32::from_bits(cur.next_u32())),
        CanonType::F64 => CanonVal::F64(f64::from_bits(cur.next_u64())),
        CanonType::Char => {
            let c = char::from_u32((cur.next_u8() as u32 % 95) + 32).unwrap_or('a');
            CanonVal::Char(c)
        }
        CanonType::String => CanonVal::String(cur.next_ascii_string(16)),
        CanonType::List(elem) => {
            let n = if depth >= 3 {
                0
            } else {
                (cur.next_u8() as usize) % 3
            };
            CanonVal::List((0..n).map(|_| build_canon_val(cur, elem, depth + 1)).collect())
        }
        CanonType::Option(inner) => {
            if cur.next_bool() {
                CanonVal::Option(Some(Box::new(build_canon_val(cur, inner, depth + 1))))
            } else {
                CanonVal::Option(None)
            }
        }
        CanonType::Result { ok, err } => {
            if cur.next_bool() {
                CanonVal::Result(Ok(ok
                    .as_ref()
                    .map(|t| Box::new(build_canon_val(cur, t, depth + 1)))))
            } else {
                CanonVal::Result(Err(err
                    .as_ref()
                    .map(|t| Box::new(build_canon_val(cur, t, depth + 1)))))
            }
        }
        CanonType::Record(fields) => CanonVal::Record(
            fields
                .iter()
                .map(|f| build_canon_val(cur, f, depth + 1))
                .collect(),
        ),
        CanonType::Variant(cases) => {
            if cases.is_empty() {
                CanonVal::Variant {
                    discriminant: 0,
                    payload: None,
                }
            } else {
                let idx = (cur.next_u8() as usize) % cases.len();
                let payload = cases[idx]
                    .as_ref()
                    .map(|t| Box::new(build_canon_val(cur, t, depth + 1)));
                CanonVal::Variant {
                    discriminant: idx as u32,
                    payload,
                }
            }
        }
        CanonType::Own(_) => CanonVal::U32(cur.next_u32()),
        CanonType::Borrow(_) => CanonVal::U32(cur.next_u32()),
    }
}

fn fuzz_component_model(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. ResourceTable handle table lifecycle (own/borrow/drop/transfer invariants).
    let mut table = ResourceTable::new(32);
    let mut owns = Vec::new();
    let mut borrows = Vec::new();
    let ops = ((cur.next_u8() as usize) % 28) + 1;
    for _ in 0..ops {
        match cur.next_u8() % 7 {
            0 => {
                if owns.len() < 8 {
                    let ty = ResourceTypeId((cur.next_u8() as u32) % 4);
                    let rep = ResourceRep(cur.next_u32());
                    if let Ok(h) = table.new_own(ty, rep) {
                        owns.push(h);
                    }
                }
            }
            1 => {
                if !owns.is_empty() && borrows.len() < 8 {
                    let h = owns[(cur.next_u8() as usize) % owns.len()];
                    if let Ok(b) = table.borrow(h) {
                        borrows.push(b);
                    }
                }
            }
            2 => {
                if !owns.is_empty() {
                    let h = owns[(cur.next_u8() as usize) % owns.len()];
                    let _ = table.rep_own(h);
                    let _ = table.lend_count(h);
                }
            }
            3 => {
                if !borrows.is_empty() {
                    let b = borrows[(cur.next_u8() as usize) % borrows.len()];
                    let _ = table.rep_borrow(b);
                }
            }
            4 => {
                if !borrows.is_empty() {
                    let idx = (cur.next_u8() as usize) % borrows.len();
                    let b = borrows.remove(idx);
                    let _ = table.drop_borrow(b);
                }
            }
            5 => {
                if !owns.is_empty() {
                    let idx = (cur.next_u8() as usize) % owns.len();
                    let h = owns[idx];
                    if table.drop_own(h).is_ok() {
                        owns.remove(idx);
                    }
                }
            }
            _ => {
                if !owns.is_empty() {
                    let idx = (cur.next_u8() as usize) % owns.len();
                    let h = owns[idx];
                    if table.transfer_own(h).is_ok() {
                        owns.remove(idx);
                    }
                }
            }
        }
    }
    let _ = table.len();
    let _ = table.is_empty();

    // 2. Canonical ABI layout + lower/lift round-trip + untrusted raw-memory lift.
    let _ = align_to(cur.next_u32(), 1u32 << (cur.next_u8() % 6));
    let _ = discriminant_size((cur.next_u16() as usize) % 1024);

    let ty = build_canon_type(&mut cur, 0);
    let _ = ty.align();
    let _ = ty.size();
    let val = build_canon_val(&mut cur, &ty, 0);

    let mut mem = CanonMemory::new(4096);
    if let Ok(ptr) = lower_alloc(&mut mem, &ty, &val) {
        let _ = lift(&mem, ptr, &ty);
    }
    let _ = mem.cabi_realloc(0, 0, 4, (cur.next_u8() as u32) % 128);
    let _ = lower(&mut mem, 16, &ty, &val);

    // Lift directly from untrusted fuzzed guest linear memory bytes.
    let rem = cur.remaining();
    let mut raw_bytes = vec![0u8; 256];
    let copy_n = rem.len().min(raw_bytes.len());
    raw_bytes[..copy_n].copy_from_slice(&rem[..copy_n]);
    let untrusted_mem = CanonMemory::from_bytes(raw_bytes, 0);
    let _ = lift(&untrusted_mem, (cur.next_u8() as u32) % 64, &ty);
}

fn fuzz_epoll_and_io_uring(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    let mut epoll = EpollTable::new();
    let mut efd = EventFd::new((cur.next_u8() as u64) % 8, cur.next_bool()).unwrap();
    let mut tfd = TimerFd::new();
    let mut sp = SocketPair::new(((cur.next_u8() as usize) % 64) + 8).unwrap();

    let _ = epoll.ctl(
        EpollCtl::Add,
        10,
        EpollFlags(cur.next_u32() & 0xC000_001F),
        100,
    );
    let _ = epoll.ctl(
        EpollCtl::Add,
        11,
        EpollFlags(cur.next_u32() & 0xC000_001F),
        101,
    );
    let _ = epoll.ctl(
        EpollCtl::Add,
        12,
        EpollFlags(cur.next_u32() & 0xC000_001F),
        102,
    );
    let _ = epoll.ctl(
        EpollCtl::Add,
        13,
        EpollFlags(cur.next_u32() & 0xC000_001F),
        103,
    );

    let mut now_ns = 1_000u64;
    let ops = ((cur.next_u8() as usize) % 28) + 1;
    for _ in 0..ops {
        now_ns = now_ns.saturating_add((cur.next_u16() as u64) % 5000);
        match cur.next_u8() % 9 {
            0 => {
                let _ = efd.write((cur.next_u8() as u64) % 10);
                epoll.sync_eventfd(10, &efd);
            }
            1 => {
                let _ = efd.read();
                let _ = efd.counter();
                epoll.sync_eventfd(10, &efd);
            }
            2 => {
                tfd.set_time(
                    now_ns,
                    (cur.next_u16() as u64) % 2000,
                    (cur.next_u16() as u64) % 2000,
                );
                let _ = tfd.tick(now_ns + 2500);
                epoll.sync_timerfd(11, &tfd);
            }
            3 => {
                let _ = tfd.read();
                if cur.next_bool() {
                    tfd.disarm();
                }
                epoll.sync_timerfd(11, &tfd);
            }
            4 => {
                let end = if cur.next_bool() {
                    SocketEnd::A
                } else {
                    SocketEnd::B
                };
                let _ = sp.write(end, &cur.next_bytes(24));
                epoll.sync_socketpair(12, 13, &sp);
            }
            5 => {
                let end = if cur.next_bool() {
                    SocketEnd::A
                } else {
                    SocketEnd::B
                };
                let mut buf = [0u8; 32];
                let _ = sp.read(end, &mut buf);
                epoll.sync_socketpair(12, 13, &sp);
            }
            6 => {
                let fd = 10 + ((cur.next_u8() as i32) % 6);
                let ctl = match cur.next_u8() % 3 {
                    0 => EpollCtl::Add,
                    1 => EpollCtl::Mod,
                    _ => EpollCtl::Del,
                };
                let _ = epoll.ctl(ctl, fd, EpollFlags(cur.next_u32()), cur.next_u64());
                epoll.set_ready(fd, EpollFlags(cur.next_u32() & 0x1F));
                epoll.clear_ready(fd, EpollFlags(cur.next_u32() & 0x1F));
                let _ = epoll.is_armed(fd);
            }
            7 => {
                let _ = epoll.wait(((cur.next_u8() as usize) % 8) + 1);
            }
            _ => {
                let end = if cur.next_bool() {
                    SocketEnd::A
                } else {
                    SocketEnd::B
                };
                sp.close(end);
                epoll.sync_socketpair(12, 13, &sp);
            }
        }
    }
    let _ = epoll.len();
    let _ = epoll.is_empty();

    // 2. IoUringShim SQE batch submission with LINK/HARDLINK/DRAIN flags.
    if let Ok(mut ring) = IoUringShim::new(16, 16) {
        let n_sqes = ((cur.next_u8() as usize) % 14) + 1;
        for i in 0..n_sqes {
            let op = match cur.next_u8() % 6 {
                0 => SqeOp::Nop,
                1 => SqeOp::Read {
                    buf_addr: cur.next_u64(),
                    len: (cur.next_u16() as u32) % 4096,
                    offset: cur.next_u64(),
                },
                2 => SqeOp::Write {
                    buf_addr: cur.next_u64(),
                    len: (cur.next_u16() as u32) % 4096,
                    offset: cur.next_u64(),
                },
                3 => SqeOp::PollAdd {
                    mask: EpollFlags(cur.next_u32() & 0x1F),
                },
                4 => SqeOp::Timeout {
                    timeout_ns: cur.next_u32() as u64,
                },
                _ => SqeOp::Close,
            };
            let mut sqe = Sqe::new(op, (cur.next_u8() as i32) % 8, i as u64);
            let f = cur.next_u8();
            if (f & 1) != 0 {
                sqe.flags |= IOSQE_IO_LINK;
            }
            if (f & 2) != 0 {
                sqe.flags |= IOSQE_IO_HARDLINK;
            }
            if (f & 4) != 0 {
                sqe.flags |= IOSQE_IO_DRAIN;
            }
            let _ = ring.push_sqe(sqe);
        }
        let fail_mask = cur.next_u16();
        let _ = ring.submit_batch(|sqe| {
            if ((fail_mask >> (sqe.user_data % 16)) & 1) != 0 {
                -5
            } else {
                0
            }
        });
        let _ = ring.pending_sqes();
        let _ = ring.pending_cqes();
        let _ = ring.pop_cqe();
        let _ = ring.drain_cqes();
        let _ = ring.drain_ipc_descriptors();
    }
}

fn fuzz_futex_and_signals(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    let jail = CollarJail::new(42, 0x1000, 0x2000);
    let mut futex = FutexTable::new(jail);
    let mut sigs = SignalTable::new(jail);

    for tid in 1..=4u64 {
        sigs.register_thread(tid);
    }
    let mut sfd = SignalFd::new(SignalSet(cur.next_u64()));

    let ops = ((cur.next_u8() as usize) % 32) + 1;
    for _ in 0..ops {
        let caller_jail = if cur.next_u8() % 8 == 0 { 99 } else { 42 };
        let tid = ((cur.next_u8() as u64) % 5) + 1;
        let uaddr = 0x1000 + (((cur.next_u8() as u64) % 16) * 4);
        match cur.next_u8() % 10 {
            0 => {
                let current_val = cur.next_u8() as u32 % 4;
                let expected = cur.next_u8() as u32 % 4;
                let bitset = if cur.next_bool() {
                    FUTEX_BITSET_MATCH_ANY
                } else {
                    cur.next_u32()
                };
                let _ = futex.wait(caller_jail, uaddr, tid, expected, current_val, bitset);
            }
            1 => {
                let _ = futex.wake(
                    caller_jail,
                    uaddr,
                    ((cur.next_u8() as usize) % 4) + 1,
                    cur.next_u32() | 1,
                );
            }
            2 => {
                let uaddr2 = 0x1000 + (((cur.next_u8() as u64) % 16) * 4);
                let _ = futex.requeue(
                    caller_jail,
                    uaddr,
                    uaddr2,
                    (cur.next_u8() as usize) % 3,
                    (cur.next_u8() as usize) % 3,
                    None,
                );
            }
            3 => {
                let _ = futex.remove_waiter(caller_jail, uaddr, tid);
                let _ = futex.waiter_count(uaddr);
            }
            4 => {
                let signum = (cur.next_u8() % 66) + 1;
                let handler = match cur.next_u8() % 3 {
                    0 => SigHandler::Default,
                    1 => SigHandler::Ignore,
                    _ => SigHandler::User(0x4000_0000 + cur.next_u16() as u64),
                };
                let flags = [SA_SIGINFO, SA_ONSTACK, SA_RESTART, SA_NODEFER, SA_RESETHAND]
                    [(cur.next_u8() as usize) % 5];
                let res = sigs.sigaction(
                    tid,
                    signum,
                    SigAction {
                        handler,
                        mask: SignalSet(cur.next_u64()),
                        flags,
                    },
                );
                // Security invariant: SIGKILL/SIGSTOP can never be caught or ignored.
                if (signum == SIGKILL || signum == SIGSTOP) && handler != SigHandler::Default {
                    assert!(res.is_err());
                }
            }
            5 => {
                let how = match cur.next_u8() % 3 {
                    0 => SigHow::Block,
                    1 => SigHow::Unblock,
                    _ => SigHow::SetMask,
                };
                let _ = sigs.sigprocmask(tid, how, SignalSet(cur.next_u64()));
                let _ = sigs.masks(tid);
            }
            6 => {
                let signum = (cur.next_u8() % 66) + 1;
                let _ = sigs.send_signal(caller_jail, 1, tid, signum);
            }
            7 => {
                if let Ok(Some(delivered)) = sigs.deliver_next(tid) {
                    let _ = sigs.sigreturn(tid, delivered.saved_mask);
                }
            }
            8 => {
                sfd.set_mask(SignalSet(cur.next_u64()));
                let _ = sigs.read_signalfd(tid, &sfd);
            }
            _ => {
                let _ = sigs.set_altstack(
                    tid,
                    if cur.next_bool() {
                        Some(SigAltStack {
                            sp: 0x2000_0000,
                            size: 8192,
                        })
                    } else {
                        None
                    },
                );
            }
        }
    }
    let _ = sigs.unregister_thread(4);
}

fn fuzz_tatami_os_migrator(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let include_identities = (data.first().copied().unwrap_or(0) & 1) != 0;

    let mut mig = OsMigrator::with_ssh_options(SshImportOptions {
        include_identity_files: include_identities,
    });

    let _ = OsMigrator::remap_legacy_app(&text[..text.len().min(64)]);
    let _ = mig.import_hyprland_conf(&text);
    let _ = mig.import_terminal_theme("fuzz-theme", &text);
    let _ = mig.import_netscape_bookmarks_html(&text);
    let _ = mig.import_gitconfig(&text);
    let _ = mig.import_ssh_config(&text);

    let report = mig.report();
    let _ = report.total_imported_items();
    let _ = report.is_empty();
    let _ = report.summary_line();
    if let Some(theme) = &report.theme {
        let _ = theme.ansi_count();
        let _ = theme.to_profile_theme_entries();
        let _ = theme.to_profile_theme_section();
    }
    if !include_identities {
        for host in &report.git_config.ssh_hosts {
            assert!(
                host.identity_file.is_none(),
                "identity_file must not be imported when include_identity_files=false"
            );
        }
    }
    let _ = mig.into_report();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    match data[0] % 5 {
        0 => fuzz_wasi_preview2(&data[1..]),
        1 => fuzz_component_model(&data[1..]),
        2 => fuzz_epoll_and_io_uring(&data[1..]),
        3 => fuzz_futex_and_signals(&data[1..]),
        _ => fuzz_tatami_os_migrator(&data[1..]),
    }
});
