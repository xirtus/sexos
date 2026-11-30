// SPDX-License-Identifier: GPL-3.0-only
//! An ordinary Rust program: nothing here knows it runs on SexOS. It checks the parts
//! of `std` a program leans on and prints what it found; `run stdhello a "b c"` shows
//! its arguments too. The last line is the score the program gate reads.
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use sex_std as _;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // `run stdhello vt`: the console as a terminal. Colours, a cursor move, and a cursor
    // position report whose answer arrives on standard input, as from any terminal.
    if args.get(1).map(String::as_str) == Some("vt") {
        print!("\x1b[2J\x1b[H\x1b[1;31mred\x1b[0m \x1b[42mgreen\x1b[0m\x1b[3;5Hthird row\x1b[6n");
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let mut reply = [0u8; 32];
        let n = std::io::Read::read(&mut std::io::stdin(), &mut reply).unwrap_or(0);
        let reply = String::from_utf8_lossy(&reply[..n]).replace('\x1b', "ESC");
        println!("\n[stdhello.vt] reply={reply}");
        return;
    }
    // `stdhello echo`: lines in, lines out, until the end of input (Term's Ctrl+D).
    if args.get(1).map(String::as_str) == Some("echo") {
        let mut lines = 0;
        for line in std::io::BufRead::lines(std::io::stdin().lock()) {
            let Ok(line) = line else { break };
            lines += 1;
            println!("got: {}", line.to_uppercase());
        }
        println!("[stdhello.echo] lines={lines}");
        std::process::exit(3);
    }
    // `stdhello count`: output until stopped (Term's Ctrl+C).
    if args.get(1).map(String::as_str) == Some("count") {
        for i in 0u64.. { println!("count {i}"); std::thread::sleep(std::time::Duration::from_millis(20)); }
    }
    // `stdhello size`: the terminal's size, then again after it changes (or a minute).
    if args.get(1).map(String::as_str) == Some("size") {
        let ((cols, rows), seen) = (sex_std::terminal::size(), sex_std::terminal::size_changes());
        println!("[stdhello.size] cols={cols} rows={rows} changes={seen}");
        let began = Instant::now();
        while sex_std::terminal::size_changes() == seen && began.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let ((cols, rows), now) = (sex_std::terminal::size(), sex_std::terminal::size_changes());
        println!("[stdhello.resized] cols={cols} rows={rows} changes={now}");
        return;
    }
    // `stdhello wait`: blocked reading standard input, until Ctrl+C ends it.
    if args.get(1).map(String::as_str) == Some("wait") {
        println!("[stdhello.wait] reading");
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        println!("[stdhello.wait] read={}", line.trim());
        return;
    }
    // `stdhello spin`: computes and never reads, writes or sleeps: only a second Ctrl+C
    // (the terminal asks Shell to stop it) ends it.
    if args.get(1).map(String::as_str) == Some("spin") {
        println!("[stdhello.spin] spinning");
        let mut x = 1u64;
        loop { x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1)); }
    }
    // `stdhello raw`: keys one at a time, unechoed, until `q`.
    if args.get(1).map(String::as_str) == Some("raw") {
        let ok = sex_std::terminal::set_raw(true);
        println!("[stdhello.raw] on={}", ok as u8);
        let mut b = [0u8; 1];
        while std::io::stdin().read(&mut b).unwrap_or(0) == 1 {
            println!("[stdhello.raw] byte={}", b[0]);
            if b[0] == b'q' { break; }
        }
        sex_std::terminal::set_raw(false);
        println!("[stdhello.raw] off");
        return;
    }
    // `stdhello bigmem GIB`: takes GIB GiB of memory in 256 MiB pieces, writes to every
    // page and reads it back: a compiler's worth of heap (scripts/program_std_gate.py
    // runs it on a machine with the memory for it).
    if args.get(1).map(String::as_str) == Some("bigmem") {
        const PIECE: usize = 256 << 20;
        let want: usize = args.get(2).and_then(|n| n.parse().ok()).unwrap_or(2);
        let began = Instant::now();
        let mut pieces: Vec<Vec<u8>> = Vec::with_capacity(want * 4);
        let mut good = true;
        for i in 0..want * 4 {
            let mut piece: Vec<u8> = Vec::new();
            if piece.try_reserve_exact(PIECE).is_err() { good = false; break; }
            piece.resize(PIECE, 0);
            for (page, at) in (0..PIECE).step_by(4096).enumerate() { piece[at] = (page + i) as u8; }
            pieces.push(piece);
        }
        // All of it is still there, each page with its own mark.
        good &= pieces.iter().enumerate().all(|(i, p)| (0..PIECE).step_by(4096).enumerate().all(|(page, at)| p[at] == (page + i) as u8));
        let bytes = pieces.len() * PIECE;
        pieces.clear();
        // Given back to this run's heap: the same pieces fit again.
        let again = (0..want * 4).all(|_| { let mut piece: Vec<u8> = Vec::new(); let ok = piece.try_reserve_exact(PIECE).is_ok(); pieces.push(piece); ok });
        sex_std::record(&format!("[stdhello.bigmem] {} bytes={bytes} again={} ms={}", if good && again { "ok" } else { "fail" }, again as u8, began.elapsed().as_millis()));
        std::process::exit(if good && again { 0 } else { 1 });
    }
    // `stdhello lockhold FILE MARK`: takes FILE's lock, says so by making MARK (whole
    // at once, by a rename), waits for MARK.release, and ends still holding the lock:
    // Files must let go of it then.
    if args.get(1).map(String::as_str) == Some("lockhold") {
        let held = std::fs::File::open(&args[2]).and_then(|f| f.lock().map(|_| f));
        let (mark, coming, release) = (&args[3], format!("{}.coming", args[3]), format!("{}.release", args[3]));
        let said = std::fs::write(&coming, if held.is_ok() { "held" } else { "refused" }).and_then(|_| std::fs::rename(&coming, mark));
        let began = Instant::now();
        while !std::fs::exists(&release).unwrap_or(false) && began.elapsed() < Duration::from_secs(120) { std::thread::sleep(Duration::from_millis(20)); }
        // Long enough for the starter to be waiting on the lock when this run ends.
        std::thread::sleep(Duration::from_millis(500));
        std::process::exit(if held.is_ok() && said.is_ok() { 0 } else { 1 });
    }
    // `stdhello put FILE TEXT`: writes TEXT to FILE (for scripts/process_gate.py: a child
    // of another program, in the folder that program shares with it).
    if args.get(1).map(String::as_str) == Some("put") {
        let wrote = std::fs::write(&args[2], &args[3]);
        sex_std::record(&format!("[stdhello.put] file={} {wrote:?}", args[2]));
        std::process::exit(if wrote.is_ok() { 0 } else { 1 });
    }
    println!("Hello from Rust std on SexOS.");
    println!("arguments: {:?}", &args[1..]);
    let mut passed = 0;
    let mut total = 0;
    let mut check = |name: &str, ok: bool| {
        total += 1;
        if ok { passed += 1; }
        println!("{} {name}", if ok { "ok  " } else { "FAIL" });
        // On the serial record too: a console in a terminal is not on it.
        if !ok { sex_std::record(&format!("[stdhello.failed] {name}")); }
    };

    let mut words = HashMap::new();
    for w in "the quick brown fox jumps over the lazy dog the end".split(' ') { *words.entry(w).or_insert(0) += 1; }
    check("HashMap and String", words["the"] == 3 && format!("{:.3}", std::f64::consts::PI) == "3.142");

    let path = "stdhello-check.txt";
    let wrote = std::fs::write(path, b"line one\nline two\n").is_ok();
    let read = std::fs::read_to_string(path).unwrap_or_default();
    check("fs::write then read_to_string", wrote && read == "line one\nline two\n");

    let appended = std::fs::OpenOptions::new().append(true).open(path).and_then(|mut f| f.write_all(b"three\n")).is_ok();
    let mut back = String::new();
    let _ = std::fs::File::open(path).and_then(|mut f| f.read_to_string(&mut back));
    check("append and File::read_to_string", appended && back.ends_with("two\nthree\n"));

    let _ = std::fs::create_dir("stdhello-dir");
    let _ = std::fs::write("stdhello-dir/inner.txt", b"x");
    let listed: Vec<String> = std::fs::read_dir("stdhello-dir").map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    check("create_dir and read_dir", listed == ["inner.txt"]);
    let meta = std::fs::metadata(path);
    check("metadata", meta.as_ref().is_ok_and(|m| m.is_file() && m.len() == 24));
    let removed = std::fs::remove_file("stdhello-dir/inner.txt").is_ok() && std::fs::remove_dir("stdhello-dir").is_ok() && std::fs::remove_file(path).is_ok();
    check("remove_file and remove_dir", removed && std::fs::metadata(path).is_err());
    check("no way out of the folder", std::fs::read("../../anything").is_err());

    // The rest of std::fs: nested folders, file types, rename, set_len, sync, remove_dir_all.
    // All of it is plain `std::fs`: what a build tool (cargo, rustc) calls unchanged.
    let nested = std::fs::create_dir_all("stdhello-tree/a/b").is_ok() && std::fs::create_dir_all("stdhello-tree/a/b").is_ok();
    let _ = std::fs::write("stdhello-tree/a/b/leaf.txt", b"0123456789");
    let types = std::fs::metadata("stdhello-tree/a").is_ok_and(|m| m.is_dir() && !m.is_file())
        && std::fs::read_dir("stdhello-tree/a").is_ok_and(|mut d| d.next().is_some_and(|e| e.is_ok_and(|e| e.file_type().is_ok_and(|t| t.is_dir()))));
    check("create_dir_all and file types", nested && types);
    let modified = std::fs::metadata("stdhello-tree/a/b/leaf.txt").and_then(|m| m.modified());
    check("metadata len and modified", modified.is_ok() && std::fs::metadata("stdhello-tree/a/b/leaf.txt").is_ok_and(|m| m.len() == 10));
    let renamed = std::fs::rename("stdhello-tree/a/b/leaf.txt", "stdhello-tree/moved.txt").is_ok()
        && std::fs::metadata("stdhello-tree/a/b/leaf.txt").is_err()
        && std::fs::read("stdhello-tree/moved.txt").is_ok_and(|b| b == b"0123456789");
    check("rename", renamed);
    let cut = std::fs::OpenOptions::new().write(true).open("stdhello-tree/moved.txt").and_then(|f| { f.set_len(4)?; f.sync_all()?; f.sync_data()?; f.metadata() });
    check("set_len and sync", cut.is_ok_and(|m| m.len() == 4) && std::fs::read("stdhello-tree/moved.txt").is_ok_and(|b| b == b"0123"));
    let copied = std::fs::copy("stdhello-tree/moved.txt", "stdhello-tree/copy.txt").is_ok_and(|n| n == 4);
    check("copy and canonicalize", copied && std::fs::canonicalize("stdhello-tree/a/../copy.txt").is_ok_and(|p| p == std::path::Path::new("/stdhello-tree/copy.txt"))
        && std::fs::canonicalize("stdhello-tree/none.txt").is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound));
    let _ = std::fs::create_dir("stdhello-tree/empty");
    check("read_dir of an empty folder", std::fs::read_dir("stdhello-tree/empty").is_ok_and(|mut d| d.next().is_none()));

    // What a build tool needs of files. Writing a temporary file, renaming it into
    // place and only then finishing with it:
    let atomic = (|| -> std::io::Result<bool> {
        let mut f = std::fs::File::create("stdhello-tree/out.tmp")?;
        f.write_all(b"first ")?;
        std::fs::write("stdhello-tree/out.bin", b"old")?;
        std::fs::rename("stdhello-tree/out.tmp", "stdhello-tree/out.bin")?;
        f.write_all(b"second")?;
        f.sync_all()?;
        Ok(f.metadata()?.len() == 12 && std::fs::read("stdhello-tree/out.bin")? == b"first second" && !std::fs::exists("stdhello-tree/out.tmp")?)
    })();
    check("rename over a file, still open", atomic.is_ok_and(|ok| ok));
    // File times: a freshness check compares them, `touch` sets them.
    let times = (|| -> std::io::Result<bool> {
        let then = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let f = std::fs::OpenOptions::new().write(true).open("stdhello-tree/copy.txt")?;
        f.set_modified(then)?;
        let by_file = f.metadata()?.modified()? == then && std::fs::metadata("stdhello-tree/copy.txt")?.modified()? == then;
        // Writing makes it now again; a newer file is newer.
        (&f).write_all(b"x")?;
        let now = std::fs::metadata("stdhello-tree/copy.txt")?.modified()?;
        let later = then + Duration::from_secs(86_400);
        f.set_times(std::fs::FileTimes::new().set_modified(later).set_accessed(later))?;
        Ok(by_file && now > later && std::fs::metadata("stdhello-tree/copy.txt")?.modified()? == later
            && std::fs::metadata("stdhello-tree/out.bin")?.modified()? > later)
    })();
    check("set_modified and modified", times.is_ok_and(|ok| ok));
    let perms = std::fs::metadata("stdhello-tree/copy.txt").and_then(|m| { let mut p = m.permissions(); p.set_readonly(false); std::fs::set_permissions("stdhello-tree/copy.txt", p) });
    check("set_permissions", perms.is_ok() && std::fs::set_permissions("stdhello-tree/none.txt", std::fs::metadata("stdhello-tree").unwrap().permissions()).is_err());
    // Advisory locks: two opens of one file are two holders, as two programs are.
    let locks = (|| -> std::io::Result<bool> {
        use std::fs::TryLockError::WouldBlock;
        let (a, b) = (std::fs::File::open("stdhello-tree/copy.txt")?, std::fs::File::open("stdhello-tree/copy.txt")?);
        a.lock()?;
        let kept_out = matches!(b.try_lock(), Err(WouldBlock)) && matches!(b.try_lock_shared(), Err(WouldBlock));
        // A copy of the descriptor is the same open file: it holds the lock too.
        let same = a.try_clone()?;
        let again = same.try_lock().is_ok();
        a.unlock()?;
        let shared = b.try_lock_shared().is_ok() && a.try_lock_shared().is_ok() && matches!(same.try_lock(), Err(WouldBlock));
        drop(same);
        b.unlock()?;
        let upgraded = a.try_lock().is_ok() && matches!(b.try_lock_shared(), Err(WouldBlock));
        // Closing the file gives the lock up.
        drop(a);
        Ok(kept_out && again && shared && upgraded && b.try_lock().is_ok())
    })();
    check("File::lock, try_lock and unlock", locks.is_ok_and(|ok| ok));
    // Another program's lock keeps this one out, and ends when that program does.
    let other = (|| -> std::io::Result<String> {
        let mut child = std::process::Command::new("stdhello").args(["lockhold", "stdhello-tree/copy.txt", "stdhello-tree/held.mark"]).spawn()?;
        let began = Instant::now();
        while !std::fs::exists("stdhello-tree/held.mark")? && began.elapsed() < Duration::from_secs(120) { std::thread::sleep(Duration::from_millis(20)); }
        let marked = began.elapsed();
        let f = std::fs::File::open("stdhello-tree/copy.txt")?;
        let mark = std::fs::read("stdhello-tree/held.mark");
        // The holder is still running (it waits for the release mark): kept out.
        let tried = f.try_lock();
        let kept_out = mark.as_ref().is_ok_and(|m| m == b"held") && matches!(tried, Err(std::fs::TryLockError::WouldBlock));
        std::fs::write("stdhello-tree/held.mark.release", "go")?;
        // Waits here until the holder ends (it never unlocks).
        f.lock()?;
        let waited = began.elapsed();
        let ended = child.wait()?;
        Ok(if kept_out && ended.success() { "ok".into() } else { format!("mark={:?} after {marked:?} try_lock={tried:?} locked after {waited:?} child={ended:?}", mark.map(|m| String::from_utf8_lossy(&m).into_owned())) })
    })();
    if !other.as_ref().is_ok_and(|r| r == "ok") { println!("lock across programs: {other:?}"); sex_std::record(&format!("[stdhello.detail] lock across programs: {other:?}")); }
    check("a lock across programs", other.is_ok_and(|r| r == "ok"));
    check("remove_dir_all", std::fs::remove_dir_all("stdhello-tree").is_ok() && std::fs::metadata("stdhello-tree").is_err());
    // Files as memory, through the memmap2 API (crates/sex-memmap2 over sex_std::mmap):
    // how rustc reads a crate's metadata and a linker its inputs and its output.
    let mapped = (|| -> std::io::Result<bool> {
        let bytes: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write("stdhello-map.bin", &bytes)?;
        let file = std::fs::File::open("stdhello-map.bin")?;
        let whole = unsafe { memmap2::Mmap::map(&file)? };
        let part = unsafe { memmap2::MmapOptions::new().offset(8192).len(100_000).map(&file)? };
        let mut copy = unsafe { memmap2::MmapOptions::new().map_copy(&file)? };
        copy[0] = 99;
        // A private copy's change stays in memory; a page-aligned address, as from mmap.
        Ok(whole[..] == bytes[..] && part[..] == bytes[8192..108_192] && whole.as_ptr() as usize % 4096 == 0 && std::fs::read("stdhello-map.bin")?[0] == 0)
    })();
    check("read-only file maps", mapped.is_ok_and(|ok| ok));
    let written = (|| -> std::io::Result<bool> {
        let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open("stdhello-out.bin")?;
        file.set_len(70_000)?;
        let mut out = unsafe { memmap2::MmapMut::map_mut(&file)? };
        for (i, b) in out.iter_mut().enumerate() { *b = (i % 199) as u8; }
        out.flush()?;
        let flushed = std::fs::read("stdhello-out.bin")?;
        out[69_999] = 7;
        drop(out);
        let after = std::fs::read("stdhello-out.bin")?;
        let mut anon = memmap2::MmapMut::map_anon(1 << 20)?;
        let zeroed = anon.iter().all(|b| *b == 0);
        anon[(1 << 20) - 1] = 1;
        // A read-only file cannot be mapped for writing.
        let refused = unsafe { memmap2::MmapMut::map_mut(&std::fs::File::open("stdhello-out.bin")?) }.is_err();
        std::fs::remove_file("stdhello-map.bin")?;
        std::fs::remove_file("stdhello-out.bin")?;
        Ok(flushed.len() == 70_000 && flushed.iter().enumerate().all(|(i, b)| *b == (i % 199) as u8) && after[69_999] == 7 && zeroed && refused)
    })();
    check("a written file map and an anonymous one", written.is_ok_and(|ok| ok));
    // A shared object loaded while running (sex_std::dl): what a compiler does with a
    // procedural macro. The library is dl/dltest.c, built with this program.
    static NOTED: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    extern "C" fn host_twice(value: i32) -> i32 { value * 2 }
    extern "C" fn host_note(value: i32) { NOTED.store(value, std::sync::atomic::Ordering::SeqCst); }
    let loaded = (|| -> std::io::Result<String> {
        const LIBRARY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libdltest.so"));
        if LIBRARY.is_empty() { return Ok("no library was built (clang missing)".into()); }
        std::fs::write("stdhello-dl.so", LIBRARY)?;
        // Its imports from this program are not there yet: refused, naming the first.
        let early = sex_std::dl::Library::open("stdhello-dl.so").err().map(|e| (e.kind(), e.to_string()));
        if !matches!(&early, Some((std::io::ErrorKind::NotFound, why)) if why.contains("undefined symbol host_")) { return Ok(format!("without its imports: {early:?}")); }
        sex_std::dl::provide("host_twice", host_twice as *const () as usize);
        sex_std::dl::provide("host_note", host_note as *const () as usize);
        let lib = sex_std::dl::Library::open("stdhello-dl.so")?;
        let again = sex_std::dl::Library::open("./stdhello-dl.so")?;
        type Two = extern "C" fn(i32, i32) -> i32;
        type None = extern "C" fn() -> i32;
        // The same file through the libloading crate's API, as a ported compiler asks.
        let by_crate = (|| -> Result<bool, libloading::Error> {
            let lib = unsafe { libloading::Library::new("stdhello-dl.so") }?;
            let add = unsafe { lib.get::<Two>(b"dl_add\0") }?;
            let shared = unsafe { lib.get::<*mut i32>(b"shared") }?;
            let missing = unsafe { lib.get::<None>(b"dl_missing") }.is_err_and(|e| e.to_string().contains("undefined symbol dl_missing"));
            Ok(add(20, 22) == 42 && !shared.is_null() && missing && unsafe { libloading::Library::new("no-such.so") }.is_err())
        })();
        let (add, built, next): (Two, None, None) = unsafe { (lib.function("dl_add").unwrap(), lib.function("dl_built").unwrap(), lib.function("dl_next").unwrap()) };
        let word: extern "C" fn(i32) -> *const std::ffi::c_char = unsafe { lib.function("dl_word") }.unwrap();
        let twice: extern "C" fn(i32) -> i32 = unsafe { lib.function("dl_twice") }.unwrap();
        let copy: extern "C" fn(*mut u8, *const u8, usize) = unsafe { lib.function("dl_copy") }.unwrap();
        let say: extern "C" fn() -> isize = unsafe { lib.function("dl_say") }.unwrap();
        let shared = lib.get("shared").map(|at| unsafe { *(at as *const i32) });
        let mut copied = [0u8; 300];
        let from: Vec<u8> = (0..300u32).map(|i| i as u8).collect();
        copy(copied.as_mut_ptr(), from.as_ptr(), 300);
        // Thread-local: this thread counts 6, 7; another starts from the template again.
        let here = (next(), next());
        let there = std::thread::spawn(move || (next(), next(), next())).join().unwrap();
        let facts = [
            ("same library twice", again.get("dl_add") == lib.get("dl_add")),
            ("a call", add(2, 3) == 5),
            ("the libloading API", matches!(by_crate, Ok(true))),
            ("the constructor ran", built() == 7),
            ("relocated data", unsafe { std::ffi::CStr::from_ptr(word(1)) }.to_bytes() == b"beta"),
            ("an import from the program", twice(21) == 42),
            ("memcpy", copied[..] == from[..]),
            ("an import from sex-std", say() == 17),
            ("exported data", shared == Some(40)),
            ("thread-local here", here == (6, 7)),
            ("thread-local on another thread", there == (6, 7, 8)),
            ("thread-local after it", next() == 8),
            ("no such symbol", lib.get("dl_absent").is_none()),
            ("the constructor called back, the destructor not yet", NOTED.load(std::sync::atomic::Ordering::SeqCst) == 1),
        ];
        let wrong: Vec<&str> = facts.iter().filter(|f| !f.1).map(|f| f.0).collect();
        drop(lib);
        if NOTED.load(std::sync::atomic::Ordering::SeqCst) != 1 { return Ok("closed while a handle was open".into()); }
        drop(again);
        // The destructor ran at the last close; a file that is no library is refused.
        let closed = NOTED.load(std::sync::atomic::Ordering::SeqCst) == 99;
        // Cut inside its program headers: what is left cannot be laid out.
        std::fs::write("stdhello-dl.so", &LIBRARY[..LIBRARY.len().min(100)])?;
        let broken = sex_std::dl::Library::open("stdhello-dl.so").is_err();
        std::fs::write("stdhello-dl.so", b"not a library at all")?;
        let text = sex_std::dl::Library::open("stdhello-dl.so").is_err();
        std::fs::remove_file("stdhello-dl.so")?;
        Ok(if wrong.is_empty() && closed && broken && text { "ok".into() } else { format!("wrong: {wrong:?} closed={closed} broken={broken} text={text}") })
    })();
    if !loaded.as_ref().is_ok_and(|r| r == "ok") { println!("dlopen: {loaded:?}"); sex_std::record(&format!("[stdhello.detail] dlopen: {loaded:?}")); }
    check("a shared object loaded, called and closed (dlopen)", loaded.is_ok_and(|r| r == "ok"));
    // Starting another program (sex_std::process; scripts/process_gate.py runs real ones).
    check("Command of a missing program", std::process::Command::new("no-such-program").status().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound));

    let counter = Arc::new(Mutex::new(0u64));
    let handles: Vec<_> = (0..4).map(|i| {
        let counter = Arc::clone(&counter);
        std::thread::spawn(move || { for _ in 0..1000 { *counter.lock().unwrap() += 1; } i })
    }).collect();
    let ids: u32 = handles.into_iter().map(|h| h.join().unwrap()).sum();
    check("threads, Arc and Mutex", *counter.lock().unwrap() == 4000 && ids == 6);
    // A parallel build: more threads than any core count here, all alive at once.
    let gate = Arc::new(std::sync::Barrier::new(24));
    let many: Vec<_> = (0..24u64).map(|i| { let gate = Arc::clone(&gate); std::thread::spawn(move || { gate.wait(); (0..50_000u64).fold(i, |a, b| a.wrapping_mul(31).wrapping_add(b)) }) }).collect();
    let joined = many.into_iter().map(|h| h.join()).filter(Result::is_ok).count();
    check("24 threads at once", joined == 24);

    let (tx, rx) = mpsc::channel();
    let producer = std::thread::spawn(move || { for i in 0..100u32 { tx.send(i).unwrap(); } });
    let sum: u32 = rx.iter().sum();
    producer.join().unwrap();
    check("mpsc channel", sum == 4950);

    let start = Instant::now();
    std::thread::sleep(Duration::from_millis(50));
    let slept = start.elapsed();
    check("Instant and sleep", slept >= Duration::from_millis(50) && slept < Duration::from_secs(5));
    check("SystemTime after 2026", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).is_ok_and(|d| d.as_secs() > 1_767_225_600));

    let caught = std::thread::spawn(|| -> u32 { "7".parse::<u32>().unwrap() * 6 }).join().ok();
    check("thread result", caught == Some(42));
    check("available_parallelism", std::thread::available_parallelism().is_ok_and(|n| n.get() >= 1));
    let mut sorted: Vec<u64> = (0..10_000u64).map(|i| (i * 7919) % 10_007).collect();
    sorted.sort_unstable();
    check("sort", sorted.windows(2).all(|w| w[0] <= w[1]));

    println!("passed {passed}/{total}");
    sex_std::record(&format!("[stdhello.{}] passed={passed}/{total}", if passed == total { "ok" } else { "fail" }));
}
