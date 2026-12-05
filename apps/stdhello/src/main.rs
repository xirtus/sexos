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
    println!("Hello from Rust std on SexOS.");
    println!("arguments: {:?}", &args[1..]);
    let mut passed = 0;
    let mut total = 0;
    let mut check = |name: &str, ok: bool| {
        total += 1;
        if ok { passed += 1; }
        println!("{} {name}", if ok { "ok  " } else { "FAIL" });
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
    use sex_std::fs::FileExt;
    let nested = std::fs::create_dir_all("stdhello-tree/a/b").is_ok() && std::fs::create_dir_all("stdhello-tree/a/b").is_ok();
    let _ = std::fs::write("stdhello-tree/a/b/leaf.txt", b"0123456789");
    let types = std::fs::metadata("stdhello-tree/a").is_ok_and(|m| m.is_dir() && !m.is_file())
        && std::fs::read_dir("stdhello-tree/a").is_ok_and(|mut d| d.next().is_some_and(|e| e.is_ok_and(|e| e.file_type().is_ok_and(|t| t.is_dir()))));
    check("create_dir_all and file types", nested && types);
    let modified = std::fs::metadata("stdhello-tree/a/b/leaf.txt").and_then(|m| m.modified());
    check("metadata len and modified", modified.is_ok() && std::fs::metadata("stdhello-tree/a/b/leaf.txt").is_ok_and(|m| m.len() == 10));
    let renamed = sex_std::fs::rename("stdhello-tree/a/b/leaf.txt", "stdhello-tree/moved.txt").is_ok()
        && std::fs::metadata("stdhello-tree/a/b/leaf.txt").is_err()
        && std::fs::read("stdhello-tree/moved.txt").is_ok_and(|b| b == b"0123456789");
    check("rename", renamed);
    let cut = std::fs::OpenOptions::new().write(true).open("stdhello-tree/moved.txt").and_then(|f| { f.truncate(4)?; f.fsync()?; f.metadata() });
    check("set_len and sync", cut.is_ok_and(|m| m.len() == 4) && std::fs::read("stdhello-tree/moved.txt").is_ok_and(|b| b == b"0123"));
    let copied = sex_std::fs::copy("stdhello-tree/moved.txt", "stdhello-tree/copy.txt").is_ok_and(|n| n == 4);
    check("copy and canonicalize", copied && sex_std::fs::canonicalize("stdhello-tree/a/../copy.txt").is_ok_and(|p| p == std::path::Path::new("/stdhello-tree/copy.txt")));
    let _ = std::fs::create_dir("stdhello-tree/empty");
    check("read_dir of an empty folder", sex_std::fs::read_dir("stdhello-tree/empty").is_ok_and(|v| v.is_empty()));
    check("remove_dir_all", sex_std::fs::remove_dir_all("stdhello-tree").is_ok() && std::fs::metadata("stdhello-tree").is_err());
    // Open files and folders are handles: they name the thing itself, not its path.
    let _ = std::fs::create_dir_all("stdhello-held/a");
    let followed = std::fs::File::create("stdhello-held/a/log.txt").and_then(|mut f| {
        f.write_all(b"before ")?;
        sex_std::fs::rename("stdhello-held/a/log.txt", "stdhello-held/renamed.txt")?;
        f.write_all(b"after")?;
        f.metadata().map(|m| m.len())
    });
    check("an open file follows its rename", followed.is_ok_and(|n| n == 12) && std::fs::read("stdhello-held/renamed.txt").is_ok_and(|b| b == b"before after"));
    let fresh = || std::fs::OpenOptions::new().write(true).create_new(true).open("stdhello-held/once.txt");
    check("create_new makes it once", fresh().is_ok() && fresh().is_err_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists));
    let held = sex_std::fs::Dir::open("stdhello-held/a");
    let moved = sex_std::fs::rename("stdhello-held/a", "stdhello-held/b").is_ok() && std::fs::create_dir("stdhello-held/a").is_ok();
    let wrote_inside = held.as_ref().is_ok_and(|d| d.create("x.txt").and_then(|mut f| f.write_all(b"held")).is_ok() && d.create_dir("sub").is_ok());
    check("a held folder follows its rename", moved && wrote_inside
        && std::fs::read("stdhello-held/b/x.txt").is_ok_and(|b| b == b"held") && std::fs::metadata("stdhello-held/a/x.txt").is_err()
        && held.as_ref().is_ok_and(|d| d.names().is_ok_and(|mut n| { n.sort(); n == ["sub", "x.txt"] })));
    let denied = |r: std::io::Result<std::fs::File>| r.is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
    check("no way out of a held folder", held.as_ref().is_ok_and(|d| denied(d.open_file("../renamed.txt")) && denied(d.open_file("sub/../../renamed.txt"))
        && denied(d.open_file("/stdhello-held/renamed.txt")) && denied(d.create("../escaped.txt")) && d.open_file("sub/../x.txt").is_ok())
        && std::fs::metadata("stdhello-held/escaped.txt").is_err());
    let other = sex_std::fs::Dir::open("stdhello-held/a");
    let across = held.as_ref().ok().zip(other.as_ref().ok()).is_some_and(|(d, o)| d.rename("x.txt", o, "y.txt").is_ok()
        && o.kind_and_len("y.txt").is_ok_and(|k| k == (false, 4)) && d.kind_and_len("x.txt").is_err() && d.kind_and_len("").is_ok_and(|k| k.0)
        && o.create_new("y.txt").is_err_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists)
        && d.remove_file("sub").is_err() && d.remove_dir("sub").is_ok() && o.remove_dir("y.txt").is_err() && o.remove_file("y.txt").is_ok());
    check("names move between held folders", across);
    let gone = std::fs::remove_dir("stdhello-held/b").is_ok() && held.as_ref().is_ok_and(|d| d.create("late.txt").is_err() && d.names().is_err());
    drop((held, other));
    check("a removed folder is gone for its holder", gone && sex_std::fs::remove_dir_all("stdhello-held").is_ok());
    // Starting another program (sex_std::process; scripts/process_gate.py runs real ones).
    check("Command of a missing program", std::process::Command::new("no-such-program").status().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound));

    let counter = Arc::new(Mutex::new(0u64));
    let handles: Vec<_> = (0..4).map(|i| {
        let counter = Arc::clone(&counter);
        std::thread::spawn(move || { for _ in 0..1000 { *counter.lock().unwrap() += 1; } i })
    }).collect();
    let ids: u32 = handles.into_iter().map(|h| h.join().unwrap()).sum();
    check("threads, Arc and Mutex", *counter.lock().unwrap() == 4000 && ids == 6);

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
